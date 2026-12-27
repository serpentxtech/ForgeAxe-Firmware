# SerpentX changes to the Forge Axe firmware

This tree is a modified version of the Braiins `forge-micro` firmware
workspace (published on GitHub as `BraiinsForge/forge-micro`), branched
from commit `4432f6bb`, the source of the `forge-axe-v20261130` release.
It is distributed under the same licence, the GNU General Public License
version 3 or later; see `COPYING`. Every Braiins copyright notice is kept.
Files added here carry a SerpentX copyright notice under the same licence.

The changes were made in December 2026. None of them changes the main
configuration record, which keeps the upstream schema. Their settings sit under storage keys of their
own (0x40, 0x42, 0x43 and 0x45), so stock firmware can be flashed back over the web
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
   of a fixed tuning by one step and records the step in the event log. It
   never goes below its floor, and never more than four steps below the value
   the operator saved. After six clean windows in a row (an hour at or under
   half the limit) it steps back up, never above the operator's value; a step
   up that has to come back down doubles that wait, up to eight hours. A rate
   of 20 % or more (or twice the limit, if that is higher) is read as a fault,
   such as a chip that stopped answering, and leaves the clock alone with one
   event-log entry. Where the guard stepped from is kept in its own record
   (key `0x43`), so a reboot does not take a lowered clock as the operator's
   value; any tuning change the operator saves clears it. Time without pool work is left out of the
   windows, so a pool outage never counts as error. A step does not reconnect
   the pools, is logged only once the config task has applied it, and never
   changes the voltage or a power tuning.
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
   - Item 5 adds the regulator protection that running above 1200 mV needs.
5. **Regulator protection.** Upstream never acted on the PSU (regulator)
   temperature or on a regulator fault: a regulator that latched its rail off
   left the miner at zero hashrate with no recovery. On the Forge Axe, judged
   against the TMP102 beside the TPS53647:
   - from 80 C the fan runs at 100 %, until the reading is back under 75 C;
   - at 90 C on two readings in a row, mining halts with the rail off, and
     resumes by itself once a fresh reading is at or under 75 C;
   - a fault the regulator raises (over-current, over-temperature, over- or
     under-voltage) halts mining for 60 s, then the rail comes back through a
     fresh bring-up, which clears the latched fault. A fault still there
     after the bring-up counts again. Three faults inside an hour keep it
     halted until the operator clears the halt. The regulator's own
     over-temperature warning (95 C) counts as a fault.
   The limits are fixed for the board, not stored, so the main record keeps
   the upstream schema.
   - Code: `ubos/ubos-thermal/src/psu_guard.rs`, `ubos/ubos-thermal/src/danger.rs`,
     `ubos/ubos-cooling/src/lib.rs`, `firmware/forge-axe/src/main.rs`.
6. **Regulator readings.** The TPS53647 is now also read for its input
   voltage and current, its output current and its own temperature. They are
   on `:8081/metrics` (`psu_voltage_volts{type="input"}`,
   `psu_current_amperes{type="input"|"output"}`, `vrm_temperature_celsius`),
   in `/api/info` (`psu_input_mv`, `psu_input_ma`, `psu_output_ma`,
   `vrm_temp_c`) and on the dashboard. The input voltage under load, against
   the supply's own voltage, shows the loss in the input connector.
   - Code: `ubos/ubos-psu/src/{psu,supply,tps53647,forge_axe,gated}.rs`.
7. **Saving keeps unchanged pools connected.** Upstream reconnects every pool
   on any configuration save. A pool now reconnects only when its own host,
   port, worker, password or protocol changed, so editing a backup does not
   interrupt the pool being mined.
   - Code: `ubos/ubos-config/src/pool.rs` (`same_endpoint`),
     `ubos/ubos-config/src/tests/pool_endpoint.rs` (new),
     `ubos/ubos-firmware/src/stratum.rs`.
8. **Best share.** The dashboard shows the best share the miner ever found,
   over every pool, kept through restarts and updates. It is stored under key
   0x45, only when it is beaten. The miner checks every 15 seconds, so a
   power cut can lose a record found in the last 15. A factory reset clears
   it. Each pool card also shows its best share since boot and how long ago
   the pool last accepted one. `/api/info` carries them as `best_ever`, and
   `best` and `last_share_s` per pool; its body buffer grew from 3072 to
   3584 bytes.
   - Code: `ubos/ubos-config/src/best_share.rs` and its tests (new),
     `ubos/ubos-config/src/{lib,message,preview}.rs`,
     `ubos/mining-protocol/src/hashing.rs`, `ubos/stratum-client/src/metrics.rs`,
     `ubos/ubos-mining/src/serial.rs`,
     `ubos/ubos-api/src/{error_rate,rest,schema/info}.rs`.
9. **Clearer dashboard and settings.** The dashboard has a card per pool that
   says Mining, Connected, Standing by or Down, and a line above the cards
   when the first pool is down. The charts use most of their height, label
   the gridlines between the ends, and keep the hover box clear of the
   cursor. The Pools page has a card per pool with labelled fields and hints,
   arrows to change the order, an Undo after removing a pool, a Show button on
   the password, and a save bar that says which pools a save will reconnect.
   Mining stays one pool at a time with backups, as upstream. The other
   settings pages gained help text, and the System page and the footer name
   the release (`ubos/ubos-webui/web/lib/release.ts`). A `.gitattributes`
   keeps text files LF.
   - Code: `ubos/ubos-webui/web/lib/{pools,release}.ts` (new),
     `ubos/ubos-webui/web/lib/{api,store,types}.ts`, `ubos/ubos-webui/web/app.tsx`,
     `ubos/ubos-webui/web/components/{Chart,ConfigGuard,ConfigLighting,ConfigMining,ConfigNetwork,ConfigPools,ConfigSystem,ConfigThermal,Dashboard}.tsx`,
     `ubos/ubos-webui/web/styles/index.css`, `.gitattributes` (new).

Per-chip clock trims were tried and removed before release. The reason given
at the time was that the four chips sit in four series voltage domains. That
was wrong: the board is one parallel domain (`num_voltage_domains: 1`), so
all four chips see the same voltage and a trim does not move voltage between
them. Trims may come back in a later version.

Modified upstream files: `README.md`, `Cargo.lock`, `firmware/forge-axe/Cargo.toml`,
`firmware/forge-axe/src/main.rs`, `firmware/forge-axe/src/rgb.rs`,
`nix/checks.nix` (adds the `ubos-led` host test row),
`ubos/ubos-api/openapi.json`, `ubos/ubos-api/src/schema/info.rs`,
`ubos/ubos-api/src/tests/rest.rs`, `ubos/ubos-asic/src/board.rs`,
`ubos/ubos-asic/src/tests/board.rs`, `ubos/ubos-machine/src/machine.rs`,
`ubos/ubos-machine/src/tests/machine.rs`, `ubos/ubos-psu/src/tests/tps53647.rs`, `ubos/ubos-api/src/{lib,rest,system}.rs`,
`ubos/ubos-api/src/schema/{info,system_info}.rs`,
`ubos/ubos-api/src/tests/{openapi,rest,system}.rs`,
`ubos/ubos-config/src/{lib,message,preview}.rs`, `ubos/ubos-led/src/lib.rs`,
`ubos/ubos-thermal/src/lib.rs` (per-chip and PSU readings, the regulator
guard), `ubos/ubos-thermal/src/danger.rs`, `ubos/ubos-thermal/Cargo.toml`,
`ubos/ubos-cooling/src/lib.rs`, `ubos/ubos-config/src/{error_guard,message,preview}.rs`,
`ubos/ubos-psu/src/{lib,psu,supply,tps53647,forge_axe,gated}.rs`,
`ubos/stratum-client/src/metrics.rs` (per-pool counters, best and last share),
`ubos/stratum-client/src/tests/state.rs`, `ubos/mining-protocol/src/hashing.rs`
and `src/tests/hashing.rs` (share difficulty), `ubos/ubos-mining/src/serial.rs`,
`ubos/ubos-config/src/pool.rs`, `ubos/ubos-config/src/tests/preview.rs`,
`ubos/ubos-firmware/src/stratum.rs`, `ubos/ubos-webui/web/app.tsx`,
`ubos/ubos-webui/dev/mock.ts`, `ubos/ubos-webui/src/tests/dashboard.rs`
(gzip budget 28 KiB to 36 KiB),
`ubos/ubos-webui/web/components/{Chart,Config,ConfigMining,ConfigNetwork,ConfigPools,ConfigSystem,ConfigThermal,Dashboard}.tsx`,
`ubos/ubos-webui/web/lib/{api,store,types}.ts`, `ubos/ubos-webui/web/styles/index.css`.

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
