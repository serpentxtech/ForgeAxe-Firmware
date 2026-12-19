# SerpentX changes to the Forge Axe firmware

This tree is a modified version of the Braiins `forge-micro` firmware
workspace (published on GitHub as `BraiinsForge/forge-micro`), branched
from commit `4432f6bb`, the source of the `forge-axe-v20261130` release.
It is distributed under the same licence, the GNU General Public License
version 3 or later; see `COPYING`. Every Braiins copyright notice is kept.
Files added here carry a SerpentX copyright notice under the same licence.

The changes were made in December 2026. The first three keep the main
configuration record in the upstream schema. Their settings sit under storage keys of their
own (0x40 and 0x42), so stock firmware can be flashed back over the web
UI or USB without losing pools, tuning or network settings. Stock firmware
ignores those keys, and so does its factory reset: a stock factory reset
leaves them stored, and they come back if this build is flashed again.
This build's own factory reset clears them.

## What changed

1. **RGB ring control.** A Lighting tab under Configuration sets the 16-LED
   ARGB ring. The modes are off, solid, breathe, mining status and chip
   temperature. You can also set the colour, brightness, breathing period,
   the temperature gradient, and an optional white flash for each accepted
   share. The default matches stock: orange, breathing.
   - Code: `ubos/ubos-config/src/lighting.rs`, `ubos/ubos-led/src/lighting.rs`,
     `firmware/forge-axe/src/rgb.rs`, `/api/lighting`.
2. **Error rate on the dashboard.** The firmware compares valid shares with the
   work the chips should do at their clock (frequency x cores x chips) over a
   rolling ten-minute window. The dashboard shows the result next to the
   expected hashrate. The hashrate counts valid shares only, so it tracks the
   clock even while a chip returns garbage. The error rate shows that loss.
   The window holds only time at one steady clock with pool work, so the
   ramp after boot and a retune are left out.
   - Code: `ubos/ubos-api/src/error_rate.rs`, `/api/info`, `/api/system/info`.
   The dashboard sidebar was also reworked: hashrate against expected,
   efficiency in J/TH, every chip's temperature, and the PSU temperature,
   with `/api/info` adding `chip_temps_c` per chain, `psu_temp_c` and
   `pool_stats` (accepted and rejected submits, difficulty and reconnects
   per pool, shown in the Pools table).
3. **Error guard (off by default).** When the error rate stays over a limit for
   two full ten-minute windows in a row, the guard lowers the saved frequency
   of a fixed tuning by one step, never below a floor, and records the step in
   the event log. Time without pool work is left out of the windows, so a pool
   outage never counts as error. The step does not reconnect the pools. It
   never raises the frequency, and never changes the voltage or a power
   tuning.
   - Code: `ubos/ubos-config/src/error_guard.rs`, `ubos/ubos-api/src/error_rate.rs`,
     `/api/error-guard`.

4. **Voltage cap raised to 1250 mV.** The board capped the core rail at
   1200 mV. The cap is now 1250 mV, the per-chip ceiling this firmware sets
   for the BM1370. That is a firmware limit, not a datasheet figure. With
   good cooling the chips run cold enough that 1200 mV limited the clock
   before heat did. The TPS53647 VOUT_MAX follows the same value, so the
   regulator still enforces the cap. The tuner also opens the cores at this
   voltage on boot, at the lowest clock, before it ramps to the saved
   setting.
   - Code: `ubos/ubos-asic/src/board.rs` (`FORGE_AXE_HASHBOARD`).
   - The firmware does not act on the PSU (regulator) temperature. Only the
     TPS53647's own 115 C over-temperature fault guards it. Watch it when
     running above 1200 mV.

Per-chip clock trims were tried and removed before release. The reason given
at the time was that the four chips sit in four series voltage domains. That
was wrong: the board is one parallel domain (`num_voltage_domains: 1`), so
all four chips see the same voltage and a trim does not move voltage between
them. Trims may come back in a later version.

Modified upstream files: `README.md`, `Cargo.lock`, `firmware/forge-axe/Cargo.toml`,
`firmware/forge-axe/src/main.rs`, `firmware/forge-axe/src/rgb.rs`,
`nix/checks.nix` (adds the `ubos-led` host test row),
`ubos/ubos-api/openapi.json`, `ubos/ubos-asic/src/board.rs`,
`ubos/ubos-asic/src/tests/board.rs`, `ubos/ubos-machine/src/machine.rs`,
`ubos/ubos-machine/src/tests/machine.rs`, `ubos/ubos-psu/src/tests/tps53647.rs`, `ubos/ubos-api/src/{lib,rest,system}.rs`,
`ubos/ubos-api/src/schema/{info,system_info}.rs`,
`ubos/ubos-api/src/tests/{openapi,rest,system}.rs`,
`ubos/ubos-config/src/{lib,message,preview}.rs`, `ubos/ubos-led/src/lib.rs`,
`ubos/ubos-thermal/src/lib.rs` (per-chip and PSU readings),
`ubos/stratum-client/src/metrics.rs` (per-pool counters),
`ubos/ubos-webui/dev/mock.ts`, `ubos/ubos-webui/src/tests/dashboard.rs`
(gzip budget 28 KiB to 32 KiB),
`ubos/ubos-webui/web/components/{Config,Dashboard}.tsx`,
`ubos/ubos-webui/web/lib/types.ts`, `ubos/ubos-webui/web/styles/index.css`.

## Building

As upstream: `nix build .#forge-axe-image` for the web-UI update file and
`nix build .#forge-axe-uf2` for USB. See `docs/SETUP.md`.

## Going back to stock

Upload the official `forge-axe-v20261130` image under
Configuration > System > Firmware, or hold BOOT, tap RESET and copy the
official `.uf2` to the drive that appears. The RP2350 boot ROM cannot be
overwritten, so the USB path always works.

Stock firmware caps the rail at 1200 mV. A saved voltage above that is
clamped to 1200 mV on stock, so set the clock to one that is stable at
1200 mV before going back.
