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

//! How far below the chain clock each chip runs.
//!
//! The tuner sets one clock for every chip of a chain. Chips of one chain
//! are not equal: one sits where the air is warmer, or needs more voltage
//! for the same clock, and it is the one that limits the chain. A trim
//! runs that chip slower than the rest, so it stops limiting the others.
//!
//! The trims sit under a key of their own, as the lighting does, so the
//! main record keeps the schema of the upstream firmware and an upstream
//! image runs every chip at the chain clock without losing anything.
//!
//! The chain driver reads the trims each time it sets the clock and
//! again whenever they change, through [`current`].

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

use crate::storage::{LoadError, Storage};

/// The storage key of the trim record, next to the lighting key.
pub const CHIP_TRIM_KEY: u8 = 0x41;

/// The most chips a chain can trim. A chip beyond it runs at the chain
/// clock.
pub const MAX_TRIM_CHIPS: usize = 8;

/// The largest trim, in MHz.
pub const MAX_TRIM_MHZ: u16 = 200;

/// The size of an encoded record.
pub(crate) const CHIP_TRIM_BUFFER_SIZE: usize = 64;

/// How far below the chain clock each chip runs, by its place on the
/// chain.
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChipTrims {
    /// MHz below the chain clock, from the first chip on the chain to the
    /// eighth; 0 to 200 each, 0 for a chip at the chain clock. A chip is
    /// never set below the lowest clock it supports.
    pub mhz_down: [u16; MAX_TRIM_CHIPS],
}

impl ChipTrims {
    /// The hash of the record's schema, as [`crate::Config`] hashes its own.
    pub const SCHEMA_HASH: [u8; 8] = postcard_schema::key::hash::fnv1a64::hash_ty_path::<Self>(
        "ubos_config::chip_trim::ChipTrims",
    );

    /// Refuse a trim above [`MAX_TRIM_MHZ`].
    ///
    /// # Errors
    ///
    /// Names the limit the trims break.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.mhz_down.iter().any(|&mhz| mhz > MAX_TRIM_MHZ) {
            return Err("chip trims must be 0 to 200 MHz");
        }
        Ok(())
    }

    /// Whether any chip runs below the chain clock.
    #[must_use]
    pub fn any(&self) -> bool {
        self.mhz_down.iter().any(|&mhz| mhz > 0)
    }

    /// The clock of the chip at `chip` when the chain runs at `chain_khz`,
    /// never below `min_khz`, nor above the chain clock.
    #[must_use]
    pub fn chip_khz(&self, chip: usize, chain_khz: u32, min_khz: u32) -> u32 {
        let down_khz = self
            .mhz_down
            .get(chip)
            .map_or(0, |&mhz| u32::from(mhz) * 1000);
        chain_khz
            .saturating_sub(down_khz)
            .max(min_khz)
            .min(chain_khz)
    }

    /// Encode behind the schema hash and return the length.
    ///
    /// # Errors
    ///
    /// Fails when `buffer` is too small.
    pub fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        crate::storage::encode_record(Self::SCHEMA_HASH, self, buffer)
    }

    /// Decode a record that `encode` wrote. A record whose trims fail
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
        let trims: Self = postcard::from_bytes(payload).map_err(|_| LoadError::Corrupt)?;
        trims.validate().map_err(|_| LoadError::Corrupt)?;
        Ok(trims)
    }
}

/// The trims in force and a count of how many times they were published,
/// so a reader can tell a change it has not applied yet.
static CURRENT: Mutex<CriticalSectionRawMutex, Cell<(u32, ChipTrims)>> = Mutex::new(Cell::new((
    0,
    ChipTrims {
        mhz_down: [0; MAX_TRIM_CHIPS],
    },
)));

/// The trims in force and their generation. The generation starts at 0,
/// with no trim, and grows by one with each publish.
#[must_use]
pub fn current() -> (u32, ChipTrims) {
    CURRENT.lock(Cell::get)
}

/// Put `trims` in force. The config task calls this once it has stored
/// them, and a test calls it to drive the chain driver; anything else
/// leaves the trims in force apart from the stored ones.
pub fn publish(trims: ChipTrims) {
    CURRENT.lock(|cell| {
        let (generation, _) = cell.get();
        cell.set((generation.wrapping_add(1), trims));
    });
}

/// Read the stored trims, or none when the record is missing or this build
/// cannot decode it.
pub(crate) async fn load<S: Storage>(storage: &mut S) -> ChipTrims {
    let mut buffer = [0u8; CHIP_TRIM_BUFFER_SIZE];
    match storage.load(CHIP_TRIM_KEY, &mut buffer).await {
        Ok(Some(record)) => ChipTrims::decode::<S::Error>(record).unwrap_or_default(),
        Ok(None) | Err(_) => ChipTrims::default(),
    }
}

/// Write the trims. Returns `false` when the store refused them.
pub(crate) async fn store<S: Storage>(trims: &ChipTrims, storage: &mut S) -> bool {
    let mut buffer = [0u8; CHIP_TRIM_BUFFER_SIZE];
    let Ok(length) = trims.encode(&mut buffer) else {
        return false;
    };
    storage
        .store(CHIP_TRIM_KEY, &buffer[..length])
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trims(first: &[u16]) -> ChipTrims {
        let mut mhz_down = [0; MAX_TRIM_CHIPS];
        mhz_down[..first.len()].copy_from_slice(first);
        ChipTrims { mhz_down }
    }

    #[test]
    fn default_trims_nothing() {
        let none = ChipTrims::default();
        assert!(!none.any());
        assert_eq!(none.validate(), Ok(()));
        assert_eq!(none.chip_khz(0, 750_000, 250_000), 750_000);
    }

    #[test]
    fn a_trim_lowers_its_chip_only() {
        let trimmed = trims(&[0, 0, 25]);
        assert_eq!(trimmed.chip_khz(1, 750_000, 250_000), 750_000);
        assert_eq!(trimmed.chip_khz(2, 750_000, 250_000), 725_000);
        assert_eq!(
            trimmed.chip_khz(MAX_TRIM_CHIPS + 3, 750_000, 250_000),
            750_000
        );
    }

    #[test]
    fn a_trim_stops_at_the_lowest_clock() {
        let trimmed = trims(&[200]);
        assert_eq!(trimmed.chip_khz(0, 300_000, 250_000), 250_000);
        // A chain already below the floor is never raised by a trim.
        assert_eq!(trimmed.chip_khz(0, 200_000, 250_000), 200_000);
    }

    #[test]
    fn validate_refuses_a_large_trim() {
        assert!(trims(&[MAX_TRIM_MHZ]).validate().is_ok());
        assert!(trims(&[MAX_TRIM_MHZ + 1]).validate().is_err());
    }

    #[test]
    fn record_round_trips() {
        let trimmed = trims(&[0, 12, 25, 50]);
        let mut buffer = [0u8; CHIP_TRIM_BUFFER_SIZE];
        let length = trimmed.encode(&mut buffer).expect("the record fits");
        assert!(matches!(ChipTrims::decode::<()>(&buffer[..length]), Ok(t) if t == trimmed));
    }

    #[test]
    fn a_record_of_another_schema_or_out_of_range_is_refused() {
        let mut buffer = [0u8; CHIP_TRIM_BUFFER_SIZE];
        let length = crate::storage::encode_record([1; 8], &trims(&[5]), &mut buffer)
            .expect("the record fits");
        assert!(matches!(
            ChipTrims::decode::<()>(&buffer[..length]),
            Err(LoadError::SchemaMismatch { .. })
        ));
        let length = trims(&[999]).encode(&mut buffer).expect("the record fits");
        assert!(matches!(
            ChipTrims::decode::<()>(&buffer[..length]),
            Err(LoadError::Corrupt)
        ));
    }

    #[test]
    fn publishing_moves_the_generation() {
        let (before, _) = current();
        publish(trims(&[10]));
        let (after, in_force) = current();
        assert_eq!(after, before.wrapping_add(1));
        assert_eq!(in_force, trims(&[10]));
    }
}
