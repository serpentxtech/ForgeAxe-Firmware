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
//! they ran, `frequency * cores * chips` integrated over time, so a ramp
//! or a retune inside the window is counted at the clock of each moment.
//!
//! A board publishes its chain layout with [`publish_chip_layout`] and
//! spawns [`error_rate_task!`]. A chip trimmed below its chain clock is
//! counted at its own clock, so a trim does not read as lost work.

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

/// Chips on one chain. Zero until the board publishes its layout.
static CHIPS_PER_CHAIN: AtomicU32 = AtomicU32::new(0);

/// Hashing cores in one chip.
static CORES_PER_CHIP: AtomicU32 = AtomicU32::new(0);

/// The lowest clock a chip runs at, the floor of a trim.
static MIN_CHIP_KHZ: AtomicU32 = AtomicU32::new(0);

/// Publish the layout of a chain: its chips, the cores of one chip, each
/// doing one hash per clock, and the lowest clock a chip supports. Call
/// once at boot.
pub fn publish_chip_layout(chips_per_chain: u8, cores_per_chip: u32, min_chip_khz: u32) {
    CHIPS_PER_CHAIN.store(u32::from(chips_per_chain), Ordering::Relaxed);
    CORES_PER_CHIP.store(cores_per_chip, Ordering::Relaxed);
    MIN_CHIP_KHZ.store(min_chip_khz, Ordering::Relaxed);
}

/// The hashes per second the chains should do, each at the clock in
/// `chain_khz` less the trim of each chip. Zero before the board
/// publishes its layout.
#[must_use]
pub fn expected_hashrate(chain_khz: impl Iterator<Item = u32>) -> Hashrate {
    let chips = CHIPS_PER_CHAIN.load(Ordering::Relaxed) as usize;
    let cores = u64::from(CORES_PER_CHIP.load(Ordering::Relaxed));
    let min_khz = MIN_CHIP_KHZ.load(Ordering::Relaxed);
    let trims = ubos_config::chip_trim::current().1;
    let hps = chain_khz.fold(0u64, |total, khz| {
        let chain_khz: u64 = (0..chips)
            .map(|chip| u64::from(trims.chip_khz(chip, khz, min_khz)))
            .sum();
        total.saturating_add(chain_khz.saturating_mul(1000).saturating_mul(cores))
    });
    Hashrate::from_hps(hps)
}

/// One sample: the valid shares counted since boot and the hashes the
/// chips should have done since the window started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sample {
    at_ms: u64,
    shares: u64,
    expected_hashes: u128,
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
    /// boot, when the chains ran at `expected_hps` since the last sample.
    /// A share count that went backwards, as after a counter reset,
    /// starts the window again.
    pub fn record(&mut self, now_ms: u64, shares: u64, expected_hps: u64) {
        let expected_hashes = match self.samples.back() {
            Some(last) if shares >= last.shares && now_ms > last.at_ms => {
                let elapsed_ms = u128::from(now_ms - last.at_ms);
                last.expected_hashes + u128::from(expected_hps) * elapsed_ms / 1000
            }
            Some(_) => {
                self.samples.clear();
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
        });
    }

    /// The rate over the window, or `None` until it holds
    /// [`MIN_SHARES`] valid shares.
    #[must_use]
    pub fn rate(&self) -> Option<ErrorRate> {
        let (first, last) = (self.samples.front()?, self.samples.back()?);
        let valid_shares = last.shares.checked_sub(first.shares)?;
        let expected_hashes = last.expected_hashes.checked_sub(first.expected_hashes)?;
        if valid_shares < MIN_SHARES || expected_hashes == 0 {
            return None;
        }
        let valid_hashes = u128::from(valid_shares) * u128::from(Shares::HASHES_PER_SHARE);
        // Valid work beyond the expected, from luck, gives a negative
        // rate, which the reader sees as noise.
        let valid_per_hundred_thousand = valid_hashes * 100_000 / expected_hashes;
        let error = 100_000_i64 - i64::try_from(valid_per_hundred_thousand).unwrap_or(i64::MAX);
        let expected_shares = expected_hashes / u128::from(Shares::HASHES_PER_SHARE);
        Some(ErrorRate {
            window_seconds: (last.at_ms - first.at_ms) / 1000,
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

/// A window this long or longer is full enough for the error guard to
/// act on: the guard never acts on a partial window after a start or a
/// step of its own.
pub const GUARD_WINDOW_SECONDS: u64 = 570;

/// Sample the chains for ever. Runs only while the miner hashes; any
/// other state clears the window. With the error guard on, a full window
/// over its limit steps a fixed tuning down; see `ubos_config::error_guard`.
pub async fn run_error_rate(
    mining: ubos_mining::Handle,
    config: ubos_config::Handle,
    bounds: &'static ubos_config::MiningBounds,
) -> ! {
    let mut ticker = Ticker::every(SAMPLE_INTERVAL);
    loop {
        let running = mining.state() == Some(ubos_mining::MiningState::Running);
        let chains = mining.chains();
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
            if running {
                window.record(now_ms, shares, expected.hps());
                window.rate()
            } else {
                window.clear();
                None
            }
        });
        if let Some(rate) = rate {
            guard(config, bounds, rate).await;
        }
        ticker.next().await;
    }
}

/// The frequency the guard would step a fixed tuning at `khz` down to, or
/// `None` when the guard is off, the window is not full, the rate is
/// within the limit, or a step would pass the guard's floor or the
/// lowest frequency the board accepts.
#[must_use]
pub fn guard_step(
    guard: &ubos_config::ErrorGuard,
    rate: &ErrorRate,
    khz: u32,
    bounds_min_khz: u32,
) -> Option<u32> {
    if rate.window_seconds < GUARD_WINDOW_SECONDS || !guard.over_limit(rate.error_millipercent) {
        return None;
    }
    guard
        .step_down_khz(khz)
        .filter(|&next| next >= bounds_min_khz)
}

/// Step a fixed tuning down when the guard says so, record it, and start
/// the window again so the next decision reads the new clock only.
async fn guard(
    config: ubos_config::Handle,
    bounds: &'static ubos_config::MiningBounds,
    rate: ErrorRate,
) {
    let settings = config.error_guard();
    if !settings.enabled {
        return;
    }
    let mut current = config.current().await;
    let ubos_config::Tuning::Fixed(target) = current.miner.tuning else {
        return;
    };
    let from_khz = target.frequency.khz();
    let Some(to_khz) = guard_step(&settings, &rate, from_khz, bounds.frequency.start().khz())
    else {
        return;
    };
    current.miner.tuning = ubos_config::Tuning::Fixed(ubos_config::FrequencyVoltageTarget {
        frequency: Frequency::from_khz(to_khz),
        ..target
    });
    config.send(ubos_config::Message::Update(current)).await;
    WINDOW.lock(|window| window.borrow_mut().clear());
    crate::events::error_guard_lowered(
        u32::try_from(rate.error_millipercent / 100).unwrap_or(0),
        from_khz / 1000,
        to_khz / 1000,
    );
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
        for second in 0..=600u64 {
            if second % 15 == 0 {
                window.record(second * 1000, second, HPS);
            }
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
        assert_eq!(
            window
                .rate()
                .expect("the window holds enough shares")
                .error_millipercent,
            2000
        );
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
        assert_eq!(
            window
                .rate()
                .expect("the window holds enough shares")
                .error_millipercent,
            0
        );
    }

    #[test]
    fn a_retune_counts_each_clock_for_its_time() {
        let mut window = Window::new();
        let mut shares = 0;
        // Half the window at 1x, half at 2x, all shares valid.
        for step in 0..=40u64 {
            let hps = if step <= 20 { HPS } else { 2 * HPS };
            window.record(step * 15_000, shares, hps);
            shares += if step < 20 { 15 } else { 30 };
        }
        assert_eq!(
            window
                .rate()
                .expect("the window holds enough shares")
                .error_millipercent,
            0
        );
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
    fn the_guard_steps_down_over_its_limit_only() {
        let guard = guard_on();
        assert_eq!(
            guard_step(&guard, &full_window(6_000), 750_000, 400_000),
            Some(725_000)
        );
        assert_eq!(
            guard_step(&guard, &full_window(4_000), 750_000, 400_000),
            None
        );
    }

    #[test]
    fn the_guard_waits_for_a_full_window() {
        let partial = ErrorRate {
            window_seconds: GUARD_WINDOW_SECONDS - 15,
            ..full_window(20_000)
        };
        assert_eq!(guard_step(&guard_on(), &partial, 750_000, 400_000), None);
    }

    #[test]
    fn the_guard_stops_at_its_floor_and_the_board_minimum() {
        let guard = guard_on();
        // The default floor is 500 MHz.
        assert_eq!(
            guard_step(&guard, &full_window(9_000), 510_000, 400_000),
            None
        );
        // A board minimum above the floor wins.
        assert_eq!(
            guard_step(&guard, &full_window(9_000), 600_000, 590_000),
            None
        );
    }

    #[test]
    fn the_guard_off_never_steps() {
        let off = ubos_config::ErrorGuard::default();
        assert_eq!(
            guard_step(&off, &full_window(50_000), 750_000, 400_000),
            None
        );
    }

    #[test]
    fn expected_hashrate_sums_chips() {
        publish_chip_layout(4, 2040, 250_000);
        let rate = expected_hashrate([600_000u32].into_iter());
        assert_eq!(rate.hps(), 600_000_000 * 4 * 2040);
    }
}
