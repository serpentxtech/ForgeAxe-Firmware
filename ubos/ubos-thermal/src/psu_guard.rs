// Copyright (C) 2026  SerpentX
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

//! `SerpentX`: the regulator guard.
//!
//! Upstream judges only chip and hashboard readings, so a hot regulator or
//! a regulator that latched its rail off went unanswered: the miner sat at
//! zero hashrate with the rail down. A board that sets a [`PsuGuard`] gets
//! three answers. The cooling loop runs the fan at full from `fan_full`.
//! The dangerous temperature flag halts mining at `halt` and clears once a
//! fresh reading is at or below `resume`. A fault the supply raises halts
//! mining for [`FAULT_HOLD_MS`], after which the rail comes back through a
//! fresh bring-up, which clears the latched fault; [`FAULTS_TO_LOCK`]
//! faults inside [`FAULT_WINDOW_MS`] keep it halted for the operator.
//!
//! The limits are fixed per board, not stored, so the main config record
//! keeps the upstream schema.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use ubos_core::units::Temperature;

/// The regulator limits of a board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PsuGuard {
    /// From this reading the fan runs at full.
    pub fan_full: Temperature,
    /// From this reading mining halts.
    pub halt: Temperature,
    /// A halt for heat clears at or below this reading.
    pub resume: Temperature,
}

/// How far under `fan_full` the reading must fall before the fan leaves
/// full, so it does not flap at the limit.
pub const FAN_FULL_HYSTERESIS: Temperature = Temperature::from_celsius(5);

/// A regulator reading older than this is not trusted: three of the longest
/// sample interval the thermal settings allow, so a slow interval does not
/// read as a dead sensor.
pub const READING_MAX_AGE_MS: u64 = 180_000;

/// Readings in a row at or above `halt` that halt mining, so one bad read
/// does not cost a rail cycle.
pub const HOT_READINGS_TO_HALT: u8 = 2;

/// How long a fault holds mining halted before the rail is tried again.
pub const FAULT_HOLD_MS: u64 = 60_000;

/// The window in which [`FAULTS_TO_LOCK`] faults keep mining halted.
pub const FAULT_WINDOW_MS: u64 = 3_600_000;

/// Faults inside [`FAULT_WINDOW_MS`] that keep mining halted until the
/// operator clears the flag.
pub const FAULTS_TO_LOCK: usize = 3;

static GUARD: Mutex<CriticalSectionRawMutex, Cell<Option<PsuGuard>>> = Mutex::new(Cell::new(None));

/// Put the regulator limits of this board in force. Call once at boot.
pub fn set_psu_guard(guard: PsuGuard) {
    GUARD.lock(|cell| cell.set(Some(guard)));
}

/// The regulator limits in force, or `None` on a board that sets none.
#[must_use]
pub fn psu_guard() -> Option<PsuGuard> {
    GUARD.lock(Cell::get)
}

/// Whether the fan must run at full for the regulator. Latches at
/// `fan_full` and lets go [`FAN_FULL_HYSTERESIS`] under it. A missing
/// reading lets go: the cooling loop has its own failsafe for a silent
/// thermal task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FanBoost {
    on: bool,
}

impl FanBoost {
    /// Whether the fan runs at full after the last update.
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.on
    }

    /// Judge `reading` against `guard` and return whether the fan runs at
    /// full.
    pub fn update(&mut self, guard: Option<PsuGuard>, reading: Option<Temperature>) -> bool {
        self.on = match (guard, reading) {
            (Some(guard), Some(reading)) => {
                let release = Temperature::from_millicelsius(
                    guard.fan_full.millicelsius() - FAN_FULL_HYSTERESIS.millicelsius(),
                );
                if self.on {
                    reading > release
                } else {
                    reading >= guard.fan_full
                }
            }
            _ => false,
        };
        self.on
    }
}

/// What holds the dangerous temperature flag for the regulator. Pure: the
/// caller hands in the clock, so the tests drive it with made-up times.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PsuTrip {
    /// The last reading and when it landed.
    last: Option<(Temperature, u64)>,
    /// A reading reached `halt`, and none since was at or below `resume`.
    hot: bool,
    /// Readings in a row at or above `halt`.
    over: u8,
    /// A fault holds the flag until this time.
    fault_until_ms: Option<u64>,
    /// Too many faults: the flag stays for the operator.
    locked: bool,
    /// The fault count of the supply this guard has taken.
    faults_seen: u32,
    /// When the latest faults landed, oldest first.
    recent: [Option<u64>; FAULTS_TO_LOCK],
}

impl PsuTrip {
    /// A guard that holds nothing.
    pub(crate) const NEW: Self = Self {
        last: None,
        hot: false,
        over: 0,
        fault_until_ms: None,
        locked: false,
        faults_seen: 0,
        recent: [None; FAULTS_TO_LOCK],
    };

    /// Take a regulator reading. Returns `true` when it is the
    /// [`HOT_READINGS_TO_HALT`]th in a row at or above `halt`.
    pub(crate) fn on_reading(
        &mut self,
        guard: Option<PsuGuard>,
        value: Temperature,
        now_ms: u64,
    ) -> bool {
        self.last = Some((value, now_ms));
        if guard.is_none_or(|guard| value < guard.halt) {
            self.over = 0;
            return false;
        }
        self.over = self.over.saturating_add(1);
        if self.over < HOT_READINGS_TO_HALT {
            return false;
        }
        self.hot = true;
        true
    }

    /// Take the supply's fault count. Returns `true` when it rose, which
    /// holds the flag for [`FAULT_HOLD_MS`], or for the operator after
    /// [`FAULTS_TO_LOCK`] faults inside [`FAULT_WINDOW_MS`].
    pub(crate) fn on_faults(&mut self, guard: Option<PsuGuard>, count: u32, now_ms: u64) -> bool {
        if count == self.faults_seen {
            return false;
        }
        self.faults_seen = count;
        if guard.is_none() {
            return false;
        }
        self.recent.rotate_left(1);
        self.recent[FAULTS_TO_LOCK - 1] = Some(now_ms);
        let in_window = self
            .recent
            .iter()
            .flatten()
            .filter(|at| now_ms.saturating_sub(**at) < FAULT_WINDOW_MS)
            .count();
        if in_window >= FAULTS_TO_LOCK {
            self.locked = true;
        }
        self.fault_until_ms = Some(now_ms.saturating_add(FAULT_HOLD_MS));
        true
    }

    /// Whether the guard holds the flag at `now_ms`, releasing what has
    /// expired: a heat trip on a fresh reading at or below `resume`, a
    /// fault trip once its hold has passed.
    pub(crate) fn holds(&mut self, guard: Option<PsuGuard>, now_ms: u64) -> bool {
        if self.hot {
            let cooled = match (guard, self.fresh(now_ms)) {
                (Some(guard), Some(reading)) => reading <= guard.resume,
                (None, _) => true,
                (Some(_), None) => false,
            };
            if cooled {
                self.hot = false;
            }
        }
        if !self.locked && self.fault_until_ms.is_some_and(|until| now_ms >= until) {
            self.fault_until_ms = None;
        }
        self.hot || self.fault_until_ms.is_some() || self.locked
    }

    /// Whether the guard tripped for a fault rather than for heat.
    #[cfg(test)]
    pub(crate) const fn holds_for_fault(&self) -> bool {
        self.locked || self.fault_until_ms.is_some()
    }

    /// The last reading, when it is younger than [`READING_MAX_AGE_MS`].
    pub(crate) fn fresh(&self, now_ms: u64) -> Option<Temperature> {
        self.last
            .filter(|(_, at)| now_ms.saturating_sub(*at) < READING_MAX_AGE_MS)
            .map(|(value, _)| value)
    }

    /// The operator cleared the flag: forget the faults. A regulator that
    /// is still at `halt`, or that has no fresh reading to show it cooled,
    /// keeps its heat trip.
    pub(crate) fn acknowledge(&mut self, guard: Option<PsuGuard>, now_ms: u64) {
        self.locked = false;
        self.fault_until_ms = None;
        self.recent = [None; FAULTS_TO_LOCK];
        let still_hot = match (guard, self.fresh(now_ms)) {
            (Some(guard), Some(reading)) => reading >= guard.halt,
            (Some(_), None) => self.hot,
            (None, _) => false,
        };
        self.hot = still_hot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUARD: PsuGuard = PsuGuard {
        fan_full: Temperature::from_celsius(80),
        halt: Temperature::from_celsius(90),
        resume: Temperature::from_celsius(75),
    };

    fn c(celsius: i32) -> Temperature {
        Temperature::from_celsius(celsius)
    }

    #[test]
    fn heat_halts_and_clears_at_resume() {
        let mut trip = PsuTrip::default();
        assert!(!trip.on_reading(Some(GUARD), c(85), 0));
        assert!(!trip.holds(Some(GUARD), 0));
        assert!(!trip.on_reading(Some(GUARD), c(90), 500), "one hot reading");
        assert!(!trip.holds(Some(GUARD), 500));
        assert!(trip.on_reading(Some(GUARD), c(90), 1_000));
        assert!(trip.holds(Some(GUARD), 1_000));
        trip.on_reading(Some(GUARD), c(80), 2_000);
        assert!(trip.holds(Some(GUARD), 2_000), "80 °C is above resume");
        trip.on_reading(Some(GUARD), c(75), 3_000);
        assert!(!trip.holds(Some(GUARD), 3_000));
    }

    #[test]
    fn a_stale_reading_never_clears_heat() {
        let mut trip = PsuTrip::default();
        trip.on_reading(Some(GUARD), c(95), 0);
        trip.on_reading(Some(GUARD), c(95), 500);
        trip.on_reading(Some(GUARD), c(60), 1_000);
        assert!(
            trip.holds(Some(GUARD), 1_000 + READING_MAX_AGE_MS),
            "the cool reading is too old"
        );
    }

    #[test]
    fn one_bad_reading_between_good_ones_does_not_halt() {
        let mut trip = PsuTrip::default();
        assert!(!trip.on_reading(Some(GUARD), c(127), 0));
        assert!(!trip.on_reading(Some(GUARD), c(60), 1_000));
        assert!(!trip.on_reading(Some(GUARD), c(127), 2_000));
        assert!(!trip.holds(Some(GUARD), 2_000));
    }

    #[test]
    fn no_guard_never_trips() {
        let mut trip = PsuTrip::default();
        assert!(!trip.on_reading(None, c(150), 0));
        assert!(!trip.on_faults(None, 1, 0));
        assert!(!trip.holds(None, 0));
    }

    #[test]
    fn a_fault_holds_for_the_hold_time() {
        let mut trip = PsuTrip::default();
        assert!(!trip.on_faults(Some(GUARD), 0, 0), "no new fault");
        assert!(trip.on_faults(Some(GUARD), 1, 10_000));
        assert!(trip.holds_for_fault());
        assert!(trip.holds(Some(GUARD), 10_000 + FAULT_HOLD_MS - 1));
        assert!(!trip.holds(Some(GUARD), 10_000 + FAULT_HOLD_MS));
        assert!(!trip.on_faults(Some(GUARD), 1, 80_000), "the same count");
    }

    #[test]
    fn three_faults_in_an_hour_lock_until_acknowledged() {
        let mut trip = PsuTrip::default();
        for (count, at) in [(1, 0), (2, 600_000), (3, 1_200_000)] {
            assert!(trip.on_faults(Some(GUARD), count, at));
        }
        assert!(trip.holds(Some(GUARD), 10_000_000), "locked");
        trip.acknowledge(Some(GUARD), 10_000_000);
        assert!(!trip.holds(Some(GUARD), 10_000_000));
    }

    #[test]
    fn faults_spread_over_hours_do_not_lock() {
        let mut trip = PsuTrip::default();
        for (count, at) in [(1, 0), (2, 3_000_000), (3, 6_000_000)] {
            trip.on_faults(Some(GUARD), count, at);
        }
        assert!(!trip.holds(Some(GUARD), 6_000_000 + FAULT_HOLD_MS));
    }

    #[test]
    fn acknowledge_keeps_a_regulator_that_is_still_hot() {
        let mut trip = PsuTrip::default();
        trip.on_reading(Some(GUARD), c(92), 0);
        trip.on_reading(Some(GUARD), c(92), 500);
        trip.acknowledge(Some(GUARD), 1_000);
        assert!(trip.holds(Some(GUARD), 1_000));
    }

    #[test]
    fn acknowledge_without_a_fresh_reading_keeps_the_heat_trip() {
        let mut trip = PsuTrip::default();
        trip.on_reading(Some(GUARD), c(92), 0);
        trip.on_reading(Some(GUARD), c(92), 500);
        let later = 500 + READING_MAX_AGE_MS;
        trip.acknowledge(Some(GUARD), later);
        assert!(trip.holds(Some(GUARD), later), "the sensor went quiet");
        trip.on_reading(Some(GUARD), c(70), later + 1_000);
        assert!(!trip.holds(Some(GUARD), later + 1_000));
    }

    #[test]
    fn the_fan_boost_latches_with_hysteresis() {
        let mut boost = FanBoost::default();
        assert!(!boost.update(Some(GUARD), Some(c(79))));
        assert!(boost.update(Some(GUARD), Some(c(80))));
        assert!(boost.update(Some(GUARD), Some(c(76))), "above 75 °C");
        assert!(!boost.update(Some(GUARD), Some(c(75))));
        assert!(boost.update(Some(GUARD), Some(c(81))));
        assert!(!boost.update(Some(GUARD), None), "no reading lets go");
        assert!(!boost.update(None, Some(c(99))), "no guard");
    }
}
