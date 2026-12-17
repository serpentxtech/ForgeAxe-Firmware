// Copyright (C) 2026  Braiins Systems s.r.o.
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
//
// Braiins Systems s.r.o. reserves the right to grant any party a license
// to this program, or any part thereof, under any terms, and such a grant
// shall be considered distinct from the grant above.

//! The 16-LED ARGB ring, lit as the operator's lighting settings say.
//!
//! The ring hangs off the ARGB header: data on GPIO45, and 5 V from the
//! header. The colour comes from `ubos_led::lighting`; this board fixes
//! the ring's shape and gathers what the miner is doing for each frame.

use embassy_rp::peripherals::PIO1;
use embassy_time::{Duration, Instant, Ticker};
use smart_leds::RGB8;
use ubos_config::{LightingConfig, LightingMode};
use ubos_core::index::HashboardIndex;
use ubos_led::lighting::{Activity, Engine, FRAME_INTERVAL_MS, Inputs, Look, Mode};
use ubos_led::rgb::RgbFrame;
use ubos_mining::MiningState;
use ubos_rp::rgb::Ws2812Ring;

pub const LED_COUNT: usize = 16;

/// Chips the ring reads the temperature of: the four BM1370 of the chain.
const LED_CHIPS: usize = 4;

/// The ring's state machine on `PIO1`.
pub const STATE_MACHINE: usize = 0;

/// GRB byte order, as the ring's WS2812 chips expect.
pub type Ring = Ws2812Ring<'static, PIO1, STATE_MACHINE, LED_COUNT>;

/// The miner's activity as the ring shows it. A danger limit wins over
/// every state, because it is the one the operator must act on.
fn activity(mining: ubos_mining::Handle, thermal: ubos_thermal::Handle) -> Activity {
    if thermal.is_dangerous() {
        return Activity::Danger;
    }
    match mining.state() {
        Some(MiningState::Running) => Activity::Mining,
        Some(MiningState::Starting) => Activity::Starting,
        Some(MiningState::WaitingForPool) | None => Activity::WaitingForPool,
        Some(MiningState::Stopped) => Activity::Stopped,
    }
}

/// The engine's view of the stored settings.
fn look_of(lighting: &LightingConfig) -> Look {
    Look {
        mode: match lighting.mode {
            LightingMode::Off => Mode::Off,
            LightingMode::Solid => Mode::Solid,
            LightingMode::Breathe => Mode::Breathe,
            LightingMode::Status => Mode::Status,
            LightingMode::Temperature => Mode::Temperature,
        },
        color: RGB8 {
            r: lighting.color.r,
            g: lighting.color.g,
            b: lighting.color.b,
        },
        brightness: lighting.brightness,
        period_ds: lighting.period_ds,
        share_flash: lighting.share_flash,
        cool_c: lighting.cool_c,
        hot_c: lighting.hot_c,
    }
}

/// Light the ring for ever. Reads every input fresh each frame, so a
/// settings change shows within one frame.
#[embassy_executor::task]
pub async fn lighting_task(
    mut ring: Ring,
    config: ubos_config::Handle,
    mining: ubos_mining::Handle,
    thermal: ubos_thermal::Handle,
    stratum: stratum_client::PoolCountersHandle,
) -> ! {
    let mut engine = Engine::new();
    let mut ticker = Ticker::every(Duration::from_millis(FRAME_INTERVAL_MS));
    loop {
        let look = look_of(&config.lighting());
        let inputs = Inputs {
            activity: activity(mining, thermal),
            // This board runs no chain sensor, so the hottest die comes
            // from what the chain's driver reports.
            hottest_mc: thermal
                .hottest_die::<LED_CHIPS>(HashboardIndex(0))
                .map(ubos_core::units::Temperature::millicelsius),
            shares_accepted: stratum.shares_accepted(),
        };
        let color = engine.frame(&look, &inputs, Instant::now().as_millis());
        ring.write(&[color; LED_COUNT]).await;
        ticker.next().await;
    }
}
