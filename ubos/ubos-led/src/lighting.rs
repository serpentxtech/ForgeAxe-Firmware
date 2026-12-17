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

//! The colour an addressable ring shows, from the operator's [`Look`]
//! and what the miner is doing.
//!
//! [`Engine::frame`] is a pure function of its inputs and the time, so the
//! tests drive it without a ring or a clock. A board gathers the
//! [`Inputs`] each frame and writes the colour to every LED. Integer
//! arithmetic only, so no board pulls in software floating point.
//!
//! The crate sits below the configuration layer, so a board fills a
//! [`Look`] from whatever settings it stores.

use smart_leds::RGB8;

/// How the ring lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Dark.
    Off,
    /// The colour, steady.
    Solid,
    /// The colour, breathing.
    Breathe,
    /// The colour while mining, a fixed colour for every other state.
    Status,
    /// Green to red with the hottest chip.
    Temperature,
}

/// What the operator asked the ring to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// How the ring lights.
    pub mode: Mode,
    /// The colour of the solid, breathing and mining-status modes.
    pub color: RGB8,
    /// Peak brightness in percent; above 100 reads as 100.
    pub brightness: u8,
    /// One breath, in tenths of a second.
    pub period_ds: u16,
    /// Flash white for each accepted share.
    pub share_flash: bool,
    /// The temperature mode is green at or below this, in degrees.
    pub cool_c: u8,
    /// The temperature mode is red and blinks at or above this.
    pub hot_c: u8,
}

/// How often a board should ask for a frame, in milliseconds.
pub const FRAME_INTERVAL_MS: u64 = 40;

/// How long a share flash lasts, in milliseconds.
pub const SHARE_FLASH_MS: u64 = 160;

/// How fast a danger or overheat warning blinks: on and off once per
/// this many milliseconds.
pub const BLINK_PERIOD_MS: u64 = 500;

/// Amber, for a miner that is bringing its chips up.
pub const STARTING: RGB8 = RGB8 {
    r: 255,
    g: 140,
    b: 0,
};

/// Blue, for a miner waiting for work from a pool.
pub const WAITING: RGB8 = RGB8 {
    r: 0,
    g: 80,
    b: 255,
};

/// Red, for a stopped miner or one held by a danger limit.
pub const STOPPED: RGB8 = RGB8 { r: 255, g: 0, b: 0 };

/// White, for a share flash and for a temperature not yet read.
pub const WHITE: RGB8 = RGB8 {
    r: 255,
    g: 255,
    b: 255,
};

/// What the miner is doing, as the ring tells it apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// Every chain is hashing.
    Mining,
    /// The chips are coming up.
    Starting,
    /// No pool has given work yet.
    WaitingForPool,
    /// Held in reset, paused, or with no mining hardware.
    Stopped,
    /// A temperature crossed its danger limit.
    Danger,
}

/// What the board reads for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// What the miner is doing.
    pub activity: Activity,
    /// The hottest chip, in millidegrees, or `None` before a reading.
    pub hottest_mc: Option<i32>,
    /// Shares the pools have accepted since boot.
    pub shares_accepted: u64,
}

/// The state that carries from frame to frame: the share count the last
/// frame saw and when the current flash ends.
#[derive(Clone, Copy, Debug, Default)]
pub struct Engine {
    last_shares: Option<u64>,
    flash_until_ms: u64,
}

impl Engine {
    /// An engine that has seen no frame.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_shares: None,
            flash_until_ms: 0,
        }
    }

    /// The colour of every LED at `now_ms`, a monotonic time.
    ///
    /// A rise in the share count starts a flash when the operator asked
    /// for one. The first frame only records the count, so a reboot with
    /// shares already counted does not flash.
    pub fn frame(&mut self, look: &Look, inputs: &Inputs, now_ms: u64) -> RGB8 {
        let rose = self
            .last_shares
            .is_some_and(|last| inputs.shares_accepted > last);
        self.last_shares = Some(inputs.shares_accepted);
        if rose && look.share_flash {
            self.flash_until_ms = now_ms + SHARE_FLASH_MS;
        }

        let peak = peak_level(look.brightness);
        if look.mode == Mode::Off {
            return RGB8::default();
        }
        if now_ms < self.flash_until_ms {
            return scale(WHITE, peak);
        }
        let period_ms = u64::from(look.period_ds) * 100;
        match look.mode {
            Mode::Off => RGB8::default(),
            Mode::Solid => scale(look.color, peak),
            Mode::Breathe => scale(look.color, breathe(peak, now_ms, period_ms)),
            Mode::Status => status(look, inputs.activity, peak, now_ms, period_ms),
            Mode::Temperature => temperature(look, inputs, peak, now_ms),
        }
    }
}

/// The level the brightness percentage reaches, 0 to 255.
#[must_use]
pub fn peak_level(brightness_percent: u8) -> u8 {
    let percent = u16::from(brightness_percent.min(100));
    // At most 255 * 100 / 100, so the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation)]
    let level = (percent * 255 / 100) as u8;
    level
}

/// The level at `now_ms` of a breath that peaks at `peak` and bottoms out
/// at a third of it, the shape the upstream firmware breathes.
#[must_use]
pub fn breathe(peak: u8, now_ms: u64, period_ms: u64) -> u8 {
    let period_ms = period_ms.max(1);
    let half = (period_ms / 2).max(1);
    let phase = now_ms % period_ms;
    // 0 at the start of the period, `half` in the middle, back to 0.
    let rise = if phase < half {
        phase
    } else {
        period_ms - phase
    }
    .min(half);
    let floor = u64::from(peak) / 3;
    let swing = u64::from(peak) - floor;
    // floor + swing at most, which is `peak`, so the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation)]
    let level = (floor + swing * rise / half) as u8;
    level
}

/// `color` at `level` of 255.
#[must_use]
pub fn scale(color: RGB8, level: u8) -> RGB8 {
    let channel = |value: u8| {
        // value * level / 255 is at most 255.
        #[allow(clippy::cast_possible_truncation)]
        let scaled = (u16::from(value) * u16::from(level) / 255) as u8;
        scaled
    };
    RGB8::new(channel(color.r), channel(color.g), channel(color.b))
}

/// `true` in the lit half of a warning blink.
fn blink_on(now_ms: u64) -> bool {
    now_ms % BLINK_PERIOD_MS < BLINK_PERIOD_MS / 2
}

fn status(look: &Look, activity: Activity, peak: u8, now_ms: u64, period_ms: u64) -> RGB8 {
    match activity {
        Activity::Mining => scale(look.color, peak),
        Activity::Starting => scale(STARTING, breathe(peak, now_ms, period_ms / 2)),
        Activity::WaitingForPool => scale(WAITING, breathe(peak, now_ms, period_ms)),
        Activity::Stopped => scale(STOPPED, peak / 2),
        Activity::Danger => scale(STOPPED, if blink_on(now_ms) { peak } else { 0 }),
    }
}

fn temperature(look: &Look, inputs: &Inputs, peak: u8, now_ms: u64) -> RGB8 {
    if inputs.activity == Activity::Danger {
        return scale(STOPPED, if blink_on(now_ms) { peak } else { 0 });
    }
    // No reading yet: a steady dim white, so it is not taken for a
    // colour of the gradient.
    let Some(hottest_mc) = inputs.hottest_mc else {
        return scale(WHITE, peak / 3);
    };
    let cool_mc = i32::from(look.cool_c) * 1000;
    let hot_mc = i32::from(look.hot_c) * 1000;
    if hottest_mc >= hot_mc {
        return scale(STOPPED, if blink_on(now_ms) { peak } else { peak / 4 });
    }
    scale(gradient(hottest_mc, cool_mc, hot_mc), peak)
}

/// Green at or below `cool_mc`, yellow halfway, red at `hot_mc`.
#[must_use]
pub fn gradient(hottest_mc: i32, cool_mc: i32, hot_mc: i32) -> RGB8 {
    let span = i64::from((hot_mc - cool_mc).max(1));
    let over = i64::from((hottest_mc - cool_mc).clamp(0, hot_mc - cool_mc));
    // 0 at cool, 510 at hot.
    let position = over * 510 / span;
    // Each arm stays within 0..=255, so the casts cannot truncate.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let color = if position <= 255 {
        RGB8 {
            r: position as u8,
            g: 255,
            b: 0,
        }
    } else {
        RGB8 {
            r: 255,
            g: (510 - position) as u8,
            b: 0,
        }
    };
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(activity: Activity) -> Inputs {
        Inputs {
            activity,
            hottest_mc: Some(70_000),
            shares_accepted: 0,
        }
    }

    /// The look the board ships: orange breathing at 38 %.
    const UPSTREAM: Look = Look {
        mode: Mode::Breathe,
        color: RGB8 {
            r: 235,
            g: 99,
            b: 7,
        },
        brightness: 38,
        period_ds: 30,
        share_flash: false,
        cool_c: 60,
        hot_c: 95,
    };

    fn config(mode: Mode) -> Look {
        Look { mode, ..UPSTREAM }
    }

    #[test]
    fn default_breathes_like_upstream() {
        // Upstream breathes the orange between 32 and 96 of 255.
        let lighting = UPSTREAM;
        let peak = peak_level(lighting.brightness);
        assert_eq!(peak, 96);
        assert_eq!(breathe(peak, 0, 3000), 32);
        assert_eq!(breathe(peak, 1500, 3000), 96);
        assert_eq!(breathe(peak, 3000, 3000), 32);
    }

    #[test]
    fn breathe_stays_within_its_floor_and_peak() {
        for now in (0..10_000).step_by(7) {
            let level = breathe(200, now, 2_000);
            assert!((66..=200).contains(&level), "{now}: {level}");
        }
    }

    #[test]
    fn off_is_dark_even_on_a_share() {
        let mut engine = Engine::new();
        let lighting = Look {
            share_flash: true,
            ..config(Mode::Off)
        };
        let mut input = inputs(Activity::Mining);
        engine.frame(&lighting, &input, 0);
        input.shares_accepted = 1;
        assert_eq!(engine.frame(&lighting, &input, 40), RGB8::default());
    }

    #[test]
    fn solid_is_steady_at_the_brightness() {
        let mut engine = Engine::new();
        let lighting = Look {
            color: RGB8 {
                r: 255,
                g: 0,
                b: 255,
            },
            brightness: 100,
            ..config(Mode::Solid)
        };
        let input = inputs(Activity::Mining);
        let first = engine.frame(&lighting, &input, 0);
        assert_eq!(first, RGB8::new(255, 0, 255));
        assert_eq!(engine.frame(&lighting, &input, 1234), first);
    }

    #[test]
    fn share_flash_fires_on_a_rise_only() {
        let mut engine = Engine::new();
        let lighting = Look {
            share_flash: true,
            brightness: 100,
            ..config(Mode::Solid)
        };
        let mut input = inputs(Activity::Mining);
        input.shares_accepted = 50;
        // The first frame records the count and does not flash.
        assert_ne!(engine.frame(&lighting, &input, 0), RGB8::new(255, 255, 255));
        input.shares_accepted = 51;
        assert_eq!(
            engine.frame(&lighting, &input, 40),
            RGB8::new(255, 255, 255)
        );
        assert_eq!(
            engine.frame(&lighting, &input, 80),
            RGB8::new(255, 255, 255)
        );
        assert_ne!(
            engine.frame(&lighting, &input, 40 + SHARE_FLASH_MS),
            RGB8::new(255, 255, 255)
        );
    }

    #[test]
    fn share_flash_off_ignores_shares() {
        let mut engine = Engine::new();
        let lighting = Look {
            brightness: 100,
            ..config(Mode::Solid)
        };
        let mut input = inputs(Activity::Mining);
        engine.frame(&lighting, &input, 0);
        input.shares_accepted = 9;
        assert_ne!(
            engine.frame(&lighting, &input, 40),
            RGB8::new(255, 255, 255)
        );
    }

    #[test]
    fn status_tells_the_states_apart() {
        let lighting = Look {
            brightness: 100,
            ..config(Mode::Status)
        };
        let mut engine = Engine::new();
        let at = |engine: &mut Engine, activity| engine.frame(&lighting, &inputs(activity), 1500);
        let mining = at(&mut engine, Activity::Mining);
        assert!(mining.r > mining.b, "mining shows the operator colour");
        assert_eq!(
            engine.frame(&lighting, &inputs(Activity::Mining), 0),
            mining,
            "mining holds the colour steady"
        );
        let waiting = at(&mut engine, Activity::WaitingForPool);
        assert!(waiting.b > waiting.r);
        let starting = at(&mut engine, Activity::Starting);
        assert!(starting.r > 0 && starting.g > 0 && starting.b == 0);
        assert_eq!(at(&mut engine, Activity::Stopped), RGB8::new(127, 0, 0));
        assert_eq!(
            engine.frame(&lighting, &inputs(Activity::Danger), 0),
            RGB8::new(255, 0, 0)
        );
        assert_eq!(
            engine.frame(&lighting, &inputs(Activity::Danger), BLINK_PERIOD_MS / 2),
            RGB8::default()
        );
    }

    #[test]
    fn gradient_runs_green_yellow_red() {
        let (cool, hot) = (60_000, 100_000);
        assert_eq!(gradient(20_000, cool, hot), RGB8 { r: 0, g: 255, b: 0 });
        assert_eq!(gradient(cool, cool, hot), RGB8 { r: 0, g: 255, b: 0 });
        assert_eq!(
            gradient(80_000, cool, hot),
            RGB8 {
                r: 255,
                g: 255,
                b: 0
            }
        );
        assert_eq!(gradient(hot, cool, hot), RGB8 { r: 255, g: 0, b: 0 });
        assert_eq!(gradient(150_000, cool, hot), RGB8 { r: 255, g: 0, b: 0 });
    }

    #[test]
    fn temperature_blinks_at_hot_and_waits_for_a_reading() {
        let lighting = Look {
            brightness: 100,
            cool_c: 60,
            hot_c: 90,
            ..config(Mode::Temperature)
        };
        let mut engine = Engine::new();
        let mut input = inputs(Activity::Mining);
        input.hottest_mc = Some(60_000);
        assert_eq!(engine.frame(&lighting, &input, 0), RGB8::new(0, 255, 0));
        input.hottest_mc = Some(95_000);
        assert_eq!(engine.frame(&lighting, &input, 0), RGB8::new(255, 0, 0));
        assert_eq!(
            engine.frame(&lighting, &input, BLINK_PERIOD_MS / 2),
            RGB8::new(63, 0, 0)
        );
        input.hottest_mc = None;
        let waiting = engine.frame(&lighting, &input, 0);
        assert!(waiting.r == waiting.g && waiting.g == waiting.b && waiting.r > 0);
        assert_eq!(
            engine.frame(&lighting, &input, 1_500),
            waiting,
            "steady, not breathing"
        );
    }
}
