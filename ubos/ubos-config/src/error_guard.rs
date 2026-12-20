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

//! The error guard: a fixed tuning that loses too much work to errors
//! steps its frequency down.
//!
//! A chip pushed past what its voltage and temperature hold returns
//! garbage for part of its work, and the hashrate the dashboard shows
//! still tracks the clock. The guard reads the error rate over a full
//! window and, above the limit, lowers the saved frequency of a fixed
//! tuning by one step, never below the floor and never more than four steps
//! under the value the operator saved. After a long run of clean windows it
//! steps back up, never above that value. A rate too high for a clock limit,
//! as from a chip that stopped answering, is logged and leaves the clock
//! alone. It never touches the voltage or a power tuning, and records each
//! step in the event log. It is off until the operator turns it on.
//!
//! The settings sit under a key of their own, as the lighting does, so the
//! main record keeps the schema of the upstream firmware.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

use crate::storage::{LoadError, Storage};

/// The storage key of the guard record, next to the chip trim key.
pub const ERROR_GUARD_KEY: u8 = 0x42;

/// The storage key of the guard's own record of where it stepped from.
pub const GUARD_BASELINE_KEY: u8 = 0x43;

/// Lowest and highest error limit, in tenths of a percent.
pub const LIMIT_RANGE_TENTHS: core::ops::RangeInclusive<u16> = 10..=500;

/// Smallest and largest step, in MHz.
pub const STEP_RANGE_MHZ: core::ops::RangeInclusive<u16> = 5..=100;

/// Lowest and highest floor, in MHz.
pub const FLOOR_RANGE_MHZ: core::ops::RangeInclusive<u16> = 250..=1000;

/// The size of an encoded record.
pub(crate) const ERROR_GUARD_BUFFER_SIZE: usize = 32;

/// When the guard steps the frequency down, and how far.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, postcard_schema::Schema,
)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ErrorGuard {
    /// Whether the guard acts. Off by default.
    pub enabled: bool,
    /// The error rate over a full ten-minute window that triggers a step,
    /// in tenths of a percent: 50 is 5 %. 10 to 500.
    pub limit_tenths: u16,
    /// How far one step lowers the frequency, in MHz. 5 to 100.
    pub step_mhz: u16,
    /// The guard never sets the frequency below this, in MHz. 250 to 1000.
    pub floor_mhz: u16,
}

impl Default for ErrorGuard {
    fn default() -> Self {
        Self {
            enabled: false,
            limit_tenths: 50,
            step_mhz: 25,
            floor_mhz: 500,
        }
    }
}

impl ErrorGuard {
    /// The hash of the record's schema.
    pub const SCHEMA_HASH: [u8; 8] = postcard_schema::key::hash::fnv1a64::hash_ty_path::<Self>(
        "ubos_config::error_guard::ErrorGuard",
    );

    /// Refuse a value outside its range.
    ///
    /// # Errors
    ///
    /// Names the field out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !LIMIT_RANGE_TENTHS.contains(&self.limit_tenths) {
            return Err("error_guard.limit_tenths must be 10 to 500 (1 % to 50 %)");
        }
        if !STEP_RANGE_MHZ.contains(&self.step_mhz) {
            return Err("error_guard.step_mhz must be 5 to 100");
        }
        if !FLOOR_RANGE_MHZ.contains(&self.floor_mhz) {
            return Err("error_guard.floor_mhz must be 250 to 1000");
        }
        Ok(())
    }

    /// The frequency one step below `khz`, or `None` when the step would
    /// pass the floor or the guard is off.
    #[must_use]
    pub fn step_down_khz(&self, khz: u32) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        let next = khz.checked_sub(u32::from(self.step_mhz) * 1000)?;
        (next >= u32::from(self.floor_mhz) * 1000).then_some(next)
    }

    /// Whether an error rate in thousandths of a percent is over the limit.
    #[must_use]
    pub fn over_limit(&self, error_millipercent: i32) -> bool {
        error_millipercent > i32::from(self.limit_tenths) * 100
    }

    /// Encode behind the schema hash and return the length.
    ///
    /// # Errors
    ///
    /// Fails when `buffer` is too small.
    pub fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        crate::storage::encode_record(Self::SCHEMA_HASH, self, buffer)
    }

    /// Decode a record that `encode` wrote. A record that fails
    /// `validate` is refused as corrupt.
    ///
    /// # Errors
    ///
    /// A record of another schema, or one that does not decode.
    pub fn decode<E>(record: &[u8]) -> Result<Self, LoadError<E>> {
        const HASH_LEN: usize = 8;
        let Some((hash, payload)) = record.split_first_chunk::<HASH_LEN>() else {
            return Err(LoadError::Corrupt);
        };
        if *hash != Self::SCHEMA_HASH {
            return Err(LoadError::SchemaMismatch {
                stored: *hash,
                expected: Self::SCHEMA_HASH,
            });
        }
        let guard: Self = postcard::from_bytes(payload).map_err(|_| LoadError::Corrupt)?;
        guard.validate().map_err(|_| LoadError::Corrupt)?;
        Ok(guard)
    }
}

static CURRENT: Mutex<CriticalSectionRawMutex, Cell<ErrorGuard>> =
    Mutex::new(Cell::new(ErrorGuard {
        enabled: false,
        limit_tenths: 50,
        step_mhz: 25,
        floor_mhz: 500,
    }));

/// The guard settings in force.
#[must_use]
pub fn current() -> ErrorGuard {
    CURRENT.lock(Cell::get)
}

/// Put `guard` in force.
pub(crate) fn publish(guard: ErrorGuard) {
    CURRENT.lock(|cell| cell.set(guard));
}

/// Read the stored settings, or the defaults when the record is missing or
/// this build cannot decode it.
pub(crate) async fn load<S: Storage>(storage: &mut S) -> ErrorGuard {
    let mut buffer = [0u8; ERROR_GUARD_BUFFER_SIZE];
    match storage.load(ERROR_GUARD_KEY, &mut buffer).await {
        Ok(Some(record)) => ErrorGuard::decode::<S::Error>(record).unwrap_or_default(),
        Ok(None) | Err(_) => ErrorGuard::default(),
    }
}

/// Write the settings. Returns `false` when the store refused them.
pub(crate) async fn store<S: Storage>(guard: &ErrorGuard, storage: &mut S) -> bool {
    let mut buffer = [0u8; ERROR_GUARD_BUFFER_SIZE];
    let Ok(length) = guard.encode(&mut buffer) else {
        return false;
    };
    storage
        .store(ERROR_GUARD_KEY, &buffer[..length])
        .await
        .is_ok()
}

/// Where the guard has moved a fixed tuning: the value the operator saved
/// and the value the guard last set. Kept in storage, so a reboot does not
/// take the guard's lowered clock as the operator's. Zero in both is no
/// record.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    postcard_schema::Schema,
)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct GuardBaseline {
    /// The frequency the operator saved, in kHz.
    pub operator_khz: u32,
    /// The frequency the guard last set, in kHz.
    pub set_khz: u32,
}

impl GuardBaseline {
    /// The hash of the record's schema.
    pub const SCHEMA_HASH: [u8; 8] = postcard_schema::key::hash::fnv1a64::hash_ty_path::<Self>(
        "ubos_config::error_guard::GuardBaseline",
    );

    /// The record after a guard step from `from_khz` to `to_khz`. A step
    /// from the value the guard last set keeps the operator's value; any
    /// other step starts from the operator's value `from_khz`.
    #[must_use]
    pub const fn after_step(self, from_khz: u32, to_khz: u32) -> Self {
        let operator_khz = if self.set_khz == from_khz && self.operator_khz != 0 {
            self.operator_khz
        } else {
            from_khz
        };
        Self {
            operator_khz,
            set_khz: to_khz,
        }
    }

    /// The operator's value and the guard's last value, or `None` for no
    /// record.
    #[must_use]
    pub const fn get(self) -> Option<(u32, u32)> {
        if self.operator_khz == 0 {
            None
        } else {
            Some((self.operator_khz, self.set_khz))
        }
    }
}

static BASELINE: Mutex<CriticalSectionRawMutex, Cell<GuardBaseline>> =
    Mutex::new(Cell::new(GuardBaseline {
        operator_khz: 0,
        set_khz: 0,
    }));

/// The guard's stored record of where it stepped from.
#[must_use]
pub fn baseline() -> GuardBaseline {
    BASELINE.lock(Cell::get)
}

/// Read the stored baseline, or none when it is missing or does not decode.
pub(crate) async fn load_baseline<S: Storage>(storage: &mut S) -> GuardBaseline {
    let mut buffer = [0u8; ERROR_GUARD_BUFFER_SIZE];
    let Ok(Some(record)) = storage.load(GUARD_BASELINE_KEY, &mut buffer).await else {
        return GuardBaseline::default();
    };
    let Some((hash, payload)) = record.split_first_chunk::<8>() else {
        return GuardBaseline::default();
    };
    if *hash != GuardBaseline::SCHEMA_HASH {
        return GuardBaseline::default();
    }
    postcard::from_bytes(payload).unwrap_or_default()
}

/// Put `baseline` in force and write it. Returns `false` when the store
/// refused it; it is in force either way.
pub(crate) async fn store_baseline<S: Storage>(baseline: GuardBaseline, storage: &mut S) -> bool {
    BASELINE.lock(|cell| cell.set(baseline));
    let mut buffer = [0u8; ERROR_GUARD_BUFFER_SIZE];
    let Ok(length) =
        crate::storage::encode_record(GuardBaseline::SCHEMA_HASH, &baseline, &mut buffer)
    else {
        return false;
    };
    storage
        .store(GUARD_BASELINE_KEY, &buffer[..length])
        .await
        .is_ok()
}

/// Put a loaded `baseline` in force.
pub(crate) fn publish_baseline(baseline: GuardBaseline) {
    BASELINE.lock(|cell| cell.set(baseline));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> ErrorGuard {
        ErrorGuard {
            enabled: true,
            ..ErrorGuard::default()
        }
    }

    #[test]
    fn default_is_off_and_valid() {
        let guard = ErrorGuard::default();
        assert!(!guard.enabled);
        assert_eq!(guard.validate(), Ok(()));
        assert_eq!(guard, current());
        assert_eq!(guard.step_down_khz(750_000), None);
    }

    #[test]
    fn a_step_stops_at_the_floor() {
        let guard = on();
        assert_eq!(guard.step_down_khz(750_000), Some(725_000));
        assert_eq!(guard.step_down_khz(525_000), Some(500_000));
        assert_eq!(guard.step_down_khz(520_000), None);
        assert_eq!(guard.step_down_khz(10_000), None);
    }

    #[test]
    fn the_limit_is_exclusive() {
        let guard = on();
        assert!(!guard.over_limit(5_000));
        assert!(guard.over_limit(5_001));
        assert!(!guard.over_limit(-3_000));
    }

    #[test]
    fn validate_refuses_each_field_out_of_range() {
        for bad in [
            ErrorGuard {
                limit_tenths: 9,
                ..on()
            },
            ErrorGuard {
                step_mhz: 101,
                ..on()
            },
            ErrorGuard {
                floor_mhz: 249,
                ..on()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_baseline_keeps_the_operators_value_across_steps() {
        let none = GuardBaseline::default();
        assert_eq!(none.get(), None);
        let first = none.after_step(925_000, 900_000);
        assert_eq!(first.get(), Some((925_000, 900_000)));
        let second = first.after_step(900_000, 875_000);
        assert_eq!(second.get(), Some((925_000, 875_000)));
        // The operator saved 850 MHz meanwhile: a step from there starts
        // a new baseline.
        let third = second.after_step(850_000, 825_000);
        assert_eq!(third.get(), Some((850_000, 825_000)));
    }

    #[test]
    fn record_round_trips_and_refuses_a_bad_one() {
        let guard = ErrorGuard {
            limit_tenths: 30,
            step_mhz: 10,
            floor_mhz: 600,
            ..on()
        };
        let mut buffer = [0u8; ERROR_GUARD_BUFFER_SIZE];
        let length = guard.encode(&mut buffer).expect("the record fits");
        assert!(matches!(ErrorGuard::decode::<()>(&buffer[..length]), Ok(g) if g == guard));
        let bad = ErrorGuard {
            step_mhz: 0,
            ..guard
        };
        let length = bad.encode(&mut buffer).expect("the record fits");
        assert!(matches!(
            ErrorGuard::decode::<()>(&buffer[..length]),
            Err(LoadError::Corrupt)
        ));
    }
}
