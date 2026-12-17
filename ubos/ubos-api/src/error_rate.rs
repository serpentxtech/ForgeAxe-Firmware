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

//! The share of the work the chips should do that they do not return as
//! valid shares, over a rolling window.
//!
//! The hashrate the dashboard shows counts valid shares, so it tracks the
//! clock even while a chip returns garbage for part of its work: an
//! undervolted chip reads as a slower one. The error rate compares the
//! valid shares with the hashes the chips should have done at the clock
//! they ran, `frequency * cores * chips` over time.
//!
//! The window only holds time at one steady clock with pool work: a
//! clock change, as in the ramp after boot or a retune, a stopped miner,
//! or a chain with no pool starts it again, so none of them reads as
//! error. A ramp moves the clock in steps the samples cannot see between,
//! which is why it is left out rather than averaged.
//!
//! A board publishes its chain layout with [`publish_chip_layout`] and
//! spawns [`error_rate_task!`].

use core::cell::RefCell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Ticker};
use portable_atomic::{AtomicU32, Ordering};
use serde::Serialize;
use ubos_core::units::{Frequency, Hashrate, Shares};

/// How often the task samples the counters.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(15);

/// Samples the window holds: 41 samples span ten minutes.
pub const WINDOW_SAMPLES: usize = 41;

/// The fewest valid shares a window needs before it reports a rate. The
/// statistical noise of a count `n` is `1/sqrt(n)`, so 400 shares keep it
/// near five percent of the rate.
pub const MIN_SHARES: u64 = 400;

/// The shortest window that reports a rate.
pub const MIN_WINDOW_SECONDS: u64 = 60;

/// A window this long or longer is full enough for the error guard to
/// judge.
pub const GUARD_WINDOW_SECONDS: u64 = 570;

/// Consecutive full windows over the limit before the guard steps.
pub const GUARD_STRIKES: u8 = 2;

/// Chips on one chain. Zero until the board publishes its layout.
static CHIPS_PER_CHAIN: AtomicU32 = AtomicU32::new(0);

/// Hashing cores in one chip.
static CORES_PER_CHIP: AtomicU32 = AtomicU32::new(0);

/// Publish the layout of a chain: its chips and the cores of one chip,
/// each doing one hash per clock. Call once at boot.
pub fn publish_chip_layout(chips_per_chain: u8, cores_per_chip: u32) {
    CHIPS_PER_CHAIN.store(u32::from(chips_per_chain), Ordering::Relaxed);
    CORES_PER_CHIP.store(cores_per_chip, Ordering::Relaxed);
}

/// The hashes per second the chains should do, each at the clock in
/// `chain_khz`. Zero before the board publishes its layout.
#[must_use]
pub fn expected_hashrate(chain_khz: impl Iterator<Item = u32>) -> Hashrate {
    let per_clock = u64::from(CHIPS_PER_CHAIN.load(Ordering::Relaxed))
        * u64::from(CORES_PER_CHIP.load(Ordering::Relaxed));
    let hps = chain_khz.fold(0u64, |total, khz| {
        total.saturating_add(
            u64::from(khz)
                .saturating_mul(1000)
                .saturating_mul(per_clock),
        )
    });
    Hashrate::from_hps(hps)
}

/// One sample: the valid shares counted since boot, the hashes the chips
/// should have done since the window started, and the rate they should
/// have hashed at when it was taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sample {
    at_ms: u64,
    shares: u64,
    expected_hashes: u128,
    expected_hps: u64,
}

/// The ring of samples. Pure, so the tests drive it with made-up
/// clocks and counts.
#[derive(Debug)]
pub struct Window {
    samples: heapless::Deque<Sample, WINDOW_SAMPLES>,
}

impl Default for Window {
    fn default() -> Self {
        Self::new()
    }
}

impl Window {
    /// An empty window.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: heapless::Deque::new(),
        }
    }

    /// Drop every sample, for a miner that stopped hashing: work it did
    /// not do while stopped must not count against it.
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Add a sample at `now_ms` with `shares` valid shares counted since
    /// boot, when the chains should hash at `expected_hps`. A clock that
    /// changed since the last sample, or a share count that went
    /// backwards, as after a counter reset, starts the window again at
    /// this sample. Returns `true` when it did.
    pub fn record(&mut self, now_ms: u64, shares: u64, expected_hps: u64) -> bool {
        let mut restarted = false;
        let expected_hashes = match self.samples.back() {
            Some(last)
                if shares >= last.shares
                    && now_ms > last.at_ms
                    && last.expected_hps == expected_hps =>
            {
                let elapsed_ms = u128::from(now_ms - last.at_ms);
                last.expected_hashes + u128::from(expected_hps) * elapsed_ms / 1000
            }
            Some(_) => {
                self.samples.clear();
                restarted = true;
                0
            }
            None => 0,
        };
        if self.samples.is_full() {
            self.samples.pop_front();
        }
        // The full deque was popped just above, so the push fits.
        let _ = self.samples.push_back(Sample {
            at_ms: now_ms,
            shares,
            expected_hashes,
            expected_hps,
        });
        restarted
    }

    /// The rate over the window, or `None` until it spans
    /// [`MIN_WINDOW_SECONDS`] and holds [`MIN_SHARES`] valid shares.
    #[must_use]
    pub fn rate(&self) -> Option<ErrorRate> {
        let (first, last) = (self.samples.front()?, self.samples.back()?);
        let valid_shares = last.shares.checked_sub(first.shares)?;
        let expected_hashes = last.expected_hashes.checked_sub(first.expected_hashes)?;
        let window_ms = last.at_ms - first.at_ms;
        if window_ms < MIN_WINDOW_SECONDS * 1000
            || valid_shares < MIN_SHARES
            || expected_hashes == 0
        {
            return None;
        }
        let valid_hashes = u128::from(valid_shares) * u128::from(Shares::HASHES_PER_SHARE);
        // Valid work beyond the expected, from luck, gives a negative
        // rate, which the reader sees as noise.
        let valid_per_hundred_thousand = valid_hashes * 100_000 / expected_hashes;
        let error = 100_000_i64 - i64::try_from(valid_per_hundred_thousand).unwrap_or(i64::MAX);
        let expected_shares = expected_hashes / u128::from(Shares::HASHES_PER_SHARE);
        Some(ErrorRate {
            window_seconds: window_ms / 1000,
            valid_shares,
            expected_shares: u64::try_from(expected_shares).unwrap_or(u64::MAX),
            error_millipercent: i32::try_from(error.clamp(-100_000, 100_000)).unwrap_or(0),
        })
    }
}

/// The error rate over the window, as `GET /api/system/info` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ErrorRate {
    /// Seconds between the first and the last sample of the window.
    pub window_seconds: u64,
    /// Valid shares at difficulty 1 counted in the window.
    pub valid_shares: u64,
    /// Shares at difficulty 1 the chips should have returned in the window
    /// at the clock they ran.
    pub expected_shares: u64,
    /// The work lost, in thousandths of a percent: 1500 is 1.5 %. Negative
    /// when luck returned more shares than expected; its noise is about
    /// `100 / sqrt(validShares)` percent.
    pub error_millipercent: i32,
}

static WINDOW: Mutex<CriticalSectionRawMutex, RefCell<Window>> =
    Mutex::new(RefCell::new(Window::new()));

/// The error rate over the window, or `None` until it holds enough shares.
#[must_use]
pub fn error_rate() -> Option<ErrorRate> {
    WINDOW.lock(|window| window.borrow().rate())
}

/// What the guard remembers between windows: how many full windows in a
/// row read over the limit, and when it last judged one, so it judges
/// windows that do not overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardState {
    strikes: u8,
    judged_at_ms: Option<u64>,
}

impl GuardState {
    /// Forget the strikes, for a window that was cleared.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Judge `rate` at `now_ms`. Returns `true` when this is the
    /// [`GUARD_STRIKES`]th full, non-overlapping window in a row over the
    /// limit, and starts counting again.
    pub fn judge(
        &mut self,
        guard: &ubos_config::ErrorGuard,
        rate: &ErrorRate,
        now_ms: u64,
    ) -> bool {
        if !guard.enabled || rate.window_seconds < GUARD_WINDOW_SECONDS {
            return false;
        }
        let window_ms = rate.window_seconds * 1000;
        if self
            .judged_at_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < window_ms)
        {
            return false;
        }
        self.judged_at_ms = Some(now_ms);
        if !guard.over_limit(rate.error_millipercent) {
            self.strikes = 0;
            return false;
        }
        self.strikes = self.strikes.saturating_add(1);
        if self.strikes < GUARD_STRIKES {
            return false;
        }
        self.strikes = 0;
        true
    }
}

/// The frequency a step takes a fixed tuning saved at `saved_khz` to, when
/// the chips run at `running_khz`: one step below the lower of the two, so
/// a tuner that holds the chips under the saved target is stepped from
/// where they are. `None` past the guard's floor or the board's minimum.
#[must_use]
pub fn guard_target(
    guard: &ubos_config::ErrorGuard,
    saved_khz: u32,
    running_khz: u32,
    bounds_min_khz: u32,
) -> Option<u32> {
    guard
        .step_down_khz(saved_khz.min(running_khz))
        .filter(|&next| next >= bounds_min_khz)
}

/// Sample the chains for ever. The window holds only time every present
/// chain had pool work and the miner was running; anything else clears
/// it. With the error guard on, two full windows in a row over its limit
/// step a fixed tuning down; see `ubos_config::error_guard`.
pub async fn run_error_rate(
    mining: ubos_mining::Handle,
    config: ubos_config::Handle,
    bounds: &'static ubos_config::MiningBounds,
) -> ! {
    let mut ticker = Ticker::every(SAMPLE_INTERVAL);
    let mut state = GuardState::default();
    loop {
        let chains = mining.chains();
        let present_count = chains
            .iter()
            .filter(|chain| chain.presence.is_present())
            .count();
        let fed_count = chains
            .iter()
            .filter(|chain| chain.presence.is_present() && chain.active_pool.is_some())
            .count();
        let fed = present_count > 0 && fed_count == present_count;
        let hashing = fed && mining.state() == Some(ubos_mining::MiningState::Running);
        let running_khz = chains
            .iter()
            .filter(|chain| chain.presence.is_present())
            .map(|chain| chain.frequency.khz())
            .min()
            .unwrap_or(0);
        let expected = expected_hashrate(
            chains
                .iter()
                .filter(|chain| chain.presence.is_present())
                .map(|chain| chain.frequency.khz()),
        );
        let shares = chains.machine_share_count().get();
        let now_ms = Instant::now().as_millis();
        let rate = WINDOW.lock(|window| {
            let mut window = window.borrow_mut();
            if hashing {
                let restarted = window.record(now_ms, shares, expected.hps());
                (restarted, window.rate())
            } else {
                window.clear();
                (true, None)
            }
        });
        let (restarted, rate) = rate;
        // A window that started again is judged afresh: strikes from the
        // clock before it do not count toward the next step.
        if restarted {
            state.reset();
        }
        if let Some(rate) = rate
            && state.judge(&config.error_guard(), &rate, now_ms)
            && step_down(config, bounds, &rate, running_khz).await
        {
            WINDOW.lock(|window| window.borrow_mut().clear());
            state.reset();
        }
        ticker.next().await;
    }
}

/// Ask the config task to lower a fixed tuning one step, and record it.
/// Returns `false` when there is nothing to lower.
async fn step_down(
    config: ubos_config::Handle,
    bounds: &'static ubos_config::MiningBounds,
    rate: &ErrorRate,
    running_khz: u32,
) -> bool {
    let settings = config.error_guard();
    let ubos_config::Tuning::Fixed(target) = config.current().await.miner.tuning else {
        return false;
    };
    let saved_khz = target.frequency.khz();
    let Some(to_khz) = guard_target(
        &settings,
        saved_khz,
        running_khz,
        bounds.frequency.start().khz(),
    ) else {
        return false;
    };
    // Applied against the committed config only if it still holds
    // `from`, so a change the operator made meanwhile wins.
    config
        .send(ubos_config::Message::LowerFixedFrequency {
            from: target.frequency,
            to: Frequency::from_khz(to_khz),
        })
        .await;
    crate::events::error_guard_lowered(
        u32::try_from(rate.error_millipercent / 100).unwrap_or(0),
        saved_khz / 1000,
        to_khz / 1000,
    );
    true
}

/// Task shell around [`run_error_rate`].
#[macro_export]
macro_rules! error_rate_task {
    () => {
        #[embassy_executor::task]
        async fn error_rate_task(
            mining: ubos_mining::Handle,
            config: ubos_config::Handle,
            bounds: &'static ubos_config::MiningBounds,
        ) -> ! {
            ubos_api::error_rate::run_error_rate(mining, config, bounds).await
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const HPS: u64 = 1u64 << 32; // One share a second at no error.

    #[test]
    fn no_rate_until_enough_shares() {
        let mut window = Window::new();
        window.record(0, 0, HPS);
        window.record(100_000, 100, HPS);
        assert_eq!(window.rate(), None);
    }

    #[test]
    fn perfect_chips_read_zero() {
        let mut window = Window::new();
        for second in (0..=600u64).step_by(15) {
            window.record(second * 1000, second, HPS);
        }
        let rate = window.rate().expect("the window holds enough shares");
        assert_eq!(rate.error_millipercent, 0);
        assert_eq!(rate.valid_shares, rate.expected_shares);
        assert_eq!(rate.window_seconds, 600);
    }

    #[test]
    fn two_percent_loss_reads_two_percent() {
        let mut window = Window::new();
        for step in 0..=40u64 {
            let seconds = step * 15;
            // 98 valid shares per 100 seconds of work.
            window.record(seconds * 1000, seconds * 98 / 100, HPS);
        }
        let rate = window.rate().expect("the window holds enough shares");
        assert_eq!(rate.error_millipercent, 2000);
    }

    #[test]
    fn the_window_slides() {
        let mut window = Window::new();
        // Ten minutes of 10 % loss, then ten minutes clean.
        let mut shares = 0;
        for step in 0..=80u64 {
            window.record(step * 15_000, shares, HPS);
            shares += if step < 40 { 15 * 9 / 10 } else { 15 };
        }
        let rate = window.rate().expect("the window holds enough shares");
        assert_eq!(rate.error_millipercent, 0);
    }

    #[test]
    fn a_clock_change_starts_the_window_again() {
        let mut window = Window::new();
        let mut shares = 0;
        // A ramp: the clock climbs every sample and nothing is reported.
        for step in 0..10u64 {
            window.record(step * 15_000, shares, (step + 1) * HPS);
            shares += 15 * (step + 2);
            assert_eq!(window.rate(), None);
        }
        // The clock settles; the window holds only the steady part.
        let settled = 10 * 15_000;
        for step in 0..=40u64 {
            window.record(settled + step * 15_000, shares, 10 * HPS);
            shares += 150;
        }
        let rate = window.rate().expect("the window holds enough shares");
        assert_eq!(rate.error_millipercent, 0);
        assert_eq!(rate.window_seconds, 600);
    }

    #[test]
    fn record_says_when_the_window_started_again() {
        let mut window = Window::new();
        assert!(!window.record(0, 0, HPS));
        assert!(!window.record(15_000, 15, HPS));
        assert!(window.record(30_000, 30, 2 * HPS), "a clock change");
        assert!(window.record(45_000, 5, 2 * HPS), "a counter reset");
    }

    #[test]
    fn no_rate_in_the_first_minute() {
        let mut window = Window::new();
        for step in 0..=3u64 {
            window.record(step * 15_000, step * 15 * 100, 100 * HPS);
        }
        assert_eq!(window.rate(), None, "45 s is too short");
        window.record(60_000, 6_000, 100 * HPS);
        assert!(window.rate().is_some());
    }

    #[test]
    fn a_counter_reset_starts_again() {
        let mut window = Window::new();
        window.record(0, 0, HPS);
        window.record(600_000, 600, HPS);
        window.record(615_000, 5, HPS);
        assert_eq!(window.rate(), None);
    }

    fn full_window(error_millipercent: i32) -> ErrorRate {
        ErrorRate {
            window_seconds: 600,
            valid_shares: 100_000,
            expected_shares: 100_000,
            error_millipercent,
        }
    }

    fn guard_on() -> ubos_config::ErrorGuard {
        ubos_config::ErrorGuard {
            enabled: true,
            ..ubos_config::ErrorGuard::default()
        }
    }

    #[test]
    fn the_guard_needs_two_windows_in_a_row() {
        let guard = guard_on();
        let mut state = GuardState::default();
        assert!(!state.judge(&guard, &full_window(6_000), 600_000));
        // The same window seen 15 s later is not judged again.
        assert!(!state.judge(&guard, &full_window(6_000), 615_000));
        assert!(state.judge(&guard, &full_window(6_000), 1_200_000));
        // A clean window between two bad ones starts the count again.
        assert!(!state.judge(&guard, &full_window(6_000), 1_800_000));
        assert!(!state.judge(&guard, &full_window(1_000), 2_400_000));
        assert!(!state.judge(&guard, &full_window(6_000), 3_000_000));
    }

    #[test]
    fn the_guard_waits_for_a_full_window_and_ignores_when_off() {
        let partial = ErrorRate {
            window_seconds: GUARD_WINDOW_SECONDS - 15,
            ..full_window(20_000)
        };
        let mut state = GuardState::default();
        for minute in 0..60 {
            assert!(!state.judge(&guard_on(), &partial, minute * 60_000));
            assert!(!state.judge(
                &ubos_config::ErrorGuard::default(),
                &full_window(50_000),
                minute * 60_000
            ));
        }
    }

    #[test]
    fn the_guard_steps_from_the_lower_clock_and_stops_at_the_floors() {
        let guard = guard_on();
        assert_eq!(
            guard_target(&guard, 750_000, 750_000, 400_000),
            Some(725_000)
        );
        // A tuner holding the chips under the saved target.
        assert_eq!(
            guard_target(&guard, 750_000, 700_000, 400_000),
            Some(675_000)
        );
        // The default floor is 500 MHz.
        assert_eq!(guard_target(&guard, 510_000, 510_000, 400_000), None);
        // A board minimum above the floor wins.
        assert_eq!(guard_target(&guard, 600_000, 600_000, 590_000), None);
    }

    #[test]
    fn expected_hashrate_sums_chips() {
        publish_chip_layout(4, 2040);
        let rate = expected_hashrate([600_000u32].into_iter());
        assert_eq!(rate.hps(), 600_000_000 * 4 * 2040);
    }
}
