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

//! The operator's settings for an addressable LED ring.
//!
//! They are kept apart from [`Config`](crate::Config), under a key of
//! their own, so the main record keeps the schema of the upstream
//! firmware. An image that does not know this key leaves the record alone
//! and keeps reading its own config, whether it arrives over the web UI or
//! over USB, and an image that knows it reads the record back. A record
//! this build cannot decode, or one never written, gives the defaults,
//! which match what the upstream firmware shows: the brand orange,
//! breathing.

use crate::storage::{LoadError, Storage};

/// The storage key of the lighting record. Upstream uses 0 and 1; a
/// distant value leaves room for theirs.
pub const LIGHTING_KEY: u8 = 0x40;

/// Highest brightness the operator can set, in percent.
pub const MAX_BRIGHTNESS_PERCENT: u8 = 100;

/// Shortest and longest breathing period, in tenths of a second.
pub const PERIOD_RANGE_DS: core::ops::RangeInclusive<u16> = 5..=100;

/// Coolest and hottest start of the temperature gradient, in degrees.
pub const GRADIENT_RANGE_C: core::ops::RangeInclusive<u8> = 20..=120;

/// The size of an encoded record: the hash and a payload well below it.
pub(crate) const LIGHTING_BUFFER_SIZE: usize = 64;

/// What the ring shows.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, postcard_schema::Schema,
)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum LightingMode {
    /// Dark.
    Off,
    /// The colour, steady.
    Solid,
    /// The colour, rising and falling over the period.
    Breathe,
    /// The colour, steady, while mining. Other states take their own
    /// colours: blue, breathing, while waiting for a pool; amber,
    /// breathing, while starting; red when stopped or held by a danger
    /// limit.
    Status,
    /// A gradient from green to red over the hottest chip temperature.
    Temperature,
}

/// One colour, eight bits per channel.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, postcard_schema::Schema,
)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

/// The upstream brand orange, which the ring shows by default.
pub const BRAND_ORANGE: Rgb = Rgb {
    r: 235,
    g: 99,
    b: 7,
};

/// The settings of the ring.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, postcard_schema::Schema,
)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LightingConfig {
    /// What the ring shows.
    pub mode: LightingMode,
    /// The colour of the solid, breathing and status modes.
    pub color: Rgb,
    /// Peak brightness in percent, 0 to 100.
    pub brightness: u8,
    /// One breath, in tenths of a second, 5 to 100.
    pub period_ds: u16,
    /// Flash the ring white for an instant on each share a pool accepts.
    pub share_flash: bool,
    /// The chip temperature the gradient starts from as green.
    pub cool_c: u8,
    /// The chip temperature the gradient reaches red at.
    pub hot_c: u8,
}

impl Default for LightingConfig {
    /// The look of the upstream firmware: the brand orange, breathing
    /// once every three seconds, at the brightness it peaks at (96 of
    /// 255).
    fn default() -> Self {
        Self {
            mode: LightingMode::Breathe,
            color: BRAND_ORANGE,
            brightness: 38,
            period_ds: 30,
            share_flash: false,
            cool_c: 60,
            hot_c: 95,
        }
    }
}

impl LightingConfig {
    /// The schema hash in front of a stored record. A change to the
    /// layout changes it, so an older record decodes as the defaults
    /// rather than misread.
    pub const SCHEMA_HASH: [u8; 8] = postcard_schema::key::hash::fnv1a64::hash_ty_path::<Self>(
        "ubos_config::lighting::LightingConfig",
    );

    /// Check every field against its range.
    ///
    /// # Errors
    ///
    /// The first failing rule, as an operator-readable string.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.brightness > MAX_BRIGHTNESS_PERCENT {
            return Err("lighting.brightness must be 0 to 100");
        }
        if !PERIOD_RANGE_DS.contains(&self.period_ds) {
            return Err("lighting.period_ds must be 5 to 100 (0.5 s to 10 s)");
        }
        if !GRADIENT_RANGE_C.contains(&self.cool_c) || !GRADIENT_RANGE_C.contains(&self.hot_c) {
            return Err("lighting.cool_c and lighting.hot_c must be 20 to 120");
        }
        if self.cool_c >= self.hot_c {
            return Err("lighting.cool_c must be below lighting.hot_c");
        }
        Ok(())
    }

    /// Encode behind [`Self::SCHEMA_HASH`] and return the length.
    ///
    /// # Errors
    ///
    /// When `buffer` is too small for the payload.
    pub fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        crate::storage::encode_record(Self::SCHEMA_HASH, self, buffer)
    }

    /// Decode a record that [`Self::encode`] wrote. A valid record whose
    /// fields fail [`Self::validate`] is refused as corrupt.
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
        let config: Self = postcard::from_bytes(payload).map_err(|_| LoadError::Corrupt)?;
        config.validate().map_err(|_| LoadError::Corrupt)?;
        Ok(config)
    }
}

/// The stored lighting, or the defaults when there is none this build
/// can use. A read failure also gives the defaults: the ring is cosmetic,
/// so nothing is worth stopping for.
pub(crate) async fn load<S: Storage>(storage: &mut S) -> LightingConfig {
    let mut buffer = [0u8; LIGHTING_BUFFER_SIZE];
    match storage.load(LIGHTING_KEY, &mut buffer).await {
        Ok(Some(record)) => LightingConfig::decode::<S::Error>(record).unwrap_or_default(),
        Ok(None) | Err(_) => LightingConfig::default(),
    }
}

/// Store `lighting` and say whether it reached the store.
pub(crate) async fn store<S: Storage>(lighting: &LightingConfig, storage: &mut S) -> bool {
    let mut buffer = [0u8; LIGHTING_BUFFER_SIZE];
    let Ok(length) = lighting.encode(&mut buffer) else {
        return false;
    };
    storage.store(LIGHTING_KEY, &buffer[..length]).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid_and_matches_upstream_look() {
        let lighting = LightingConfig::default();
        assert_eq!(lighting.validate(), Ok(()));
        assert_eq!(lighting.mode, LightingMode::Breathe);
        assert_eq!(lighting.color, BRAND_ORANGE);
    }

    #[test]
    fn record_round_trips() {
        let lighting = LightingConfig {
            mode: LightingMode::Temperature,
            color: Rgb { r: 1, g: 2, b: 3 },
            brightness: 100,
            period_ds: 5,
            share_flash: true,
            cool_c: 50,
            hot_c: 90,
        };
        let mut buffer = [0u8; LIGHTING_BUFFER_SIZE];
        let length = lighting.encode(&mut buffer).expect("the record fits");
        assert!(matches!(LightingConfig::decode::<()>(&buffer[..length]), Ok(l) if l == lighting));
    }

    #[test]
    fn a_record_of_another_schema_is_refused() {
        let mut buffer = [0u8; LIGHTING_BUFFER_SIZE];
        let length = LightingConfig::default()
            .encode(&mut buffer)
            .expect("the record fits");
        buffer[0] ^= 0xFF;
        assert!(matches!(
            LightingConfig::decode::<()>(&buffer[..length]),
            Err(LoadError::SchemaMismatch { .. })
        ));
        assert!(matches!(
            LightingConfig::decode::<()>(&[1, 2, 3]),
            Err(LoadError::Corrupt)
        ));
    }

    #[test]
    fn a_stored_record_out_of_range_is_refused() {
        let lighting = LightingConfig {
            brightness: 101,
            ..LightingConfig::default()
        };
        let mut buffer = [0u8; LIGHTING_BUFFER_SIZE];
        let length = lighting.encode(&mut buffer).expect("the record fits");
        assert!(matches!(
            LightingConfig::decode::<()>(&buffer[..length]),
            Err(LoadError::Corrupt)
        ));
    }

    #[test]
    fn validate_refuses_each_bad_field() {
        let ok = LightingConfig::default();
        for bad in [
            LightingConfig {
                brightness: 101,
                ..ok
            },
            LightingConfig { period_ds: 4, ..ok },
            LightingConfig {
                period_ds: 101,
                ..ok
            },
            LightingConfig { cool_c: 19, ..ok },
            LightingConfig { hot_c: 121, ..ok },
            LightingConfig {
                cool_c: 90,
                hot_c: 90,
                ..ok
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert_eq!(
            LightingConfig {
                brightness: 0,
                ..ok
            }
            .validate(),
            Ok(())
        );
    }
}
