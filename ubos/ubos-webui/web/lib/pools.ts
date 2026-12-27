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

// SerpentX: pool helpers for the Pools page and the dashboard.

/** One colour per pool slot, the same on the Pools page and the dashboard. */
export const POOL_COLORS = ['#8b7cff', '#2bb3a3', '#e8a33d'];

/** What the dashboard knows about one pool on a poll. */
export interface PoolFacts {
  /** The board has a working connection to it. */
  alive: boolean;
  /** The miner is hashing. */
  running: boolean;
  /** The chains mine this pool now. */
  mined: boolean;
  /** The first pool, the one meant to be mined. */
  primary: boolean;
}

/**
 * A pool card's status. The first pool reads `down` (red) when it is down;
 * a backup that is down reads `off` (grey), as nothing waits on it. Words a
 * newcomer can read: Mining, Connected, Standing by, Down.
 */
export function poolStatus({ alive, running, mined, primary }: PoolFacts): { text: string; cls: string } {
  if (!alive) return { text: 'Down', cls: primary ? 'down' : 'off' };
  if (running && mined) return { text: 'Mining', cls: 'live' };
  if (primary) return { text: 'Connected', cls: 'live' };
  return { text: 'Standing by', cls: 'standby' };
}

/**
 * The line over the pool cards while the first pool is down, or '' while it
 * is up. `mining` is the slot the miner is on, or null when it mines none;
 * `running` is false while mining is paused or stopped, when no pool is.
 */
export function downNote(firstDown: boolean, mining: number | null, running: boolean): string {
  if (!firstDown) return '';
  if (!running) return 'Pool 1 is down.';
  return mining === null
    ? 'Pool 1 is down, and no backup pool is mining. Check the pool address and your internet connection.'
    : `Pool 1 is down. The miner is on Pool ${mining + 1} until it is back.`;
}

/** A share difficulty as the pool cards show it: 950, 1.23 K, 4.29 G, 1.50 T. `0` is none yet. */
export function fmtDiff(difficulty: number): string {
  if (!difficulty) return '—';
  const units = ['', ' K', ' M', ' G', ' T', ' P', ' E'];
  let value = difficulty;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  return unit === 0 ? String(Math.floor(value)) : value.toFixed(2) + units[unit];
}

/** How long ago the last share was: 5 s ago, 2 min ago, 2 h ago, 1 d ago. */
export function fmtAgo(seconds: number | null | undefined): string {
  if (seconds == null) return 'None yet';
  if (seconds < 60) return `${seconds} s ago`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)} h ago`;
  return `${Math.floor(seconds / 86_400)} d ago`;
}

/** What a pool connection is made of; a change to any part reconnects it. */
export interface Endpoint {
  host: string;
  port: number;
  user: string;
  /** The password, or the protocol and key for Stratum V2. */
  secret: string;
}

const sameEndpoint = (a: Endpoint, b: Endpoint): boolean =>
  a.host === b.host && a.port === b.port && a.user === b.user && a.secret === b.secret;

const joinPools = (slots: number[]): string => {
  const names = slots.map((slot) => `Pool ${slot + 1}`);
  return names.length > 1 ? names.slice(0, -1).join(', ') + ' and ' + names[names.length - 1] : names[0];
};

/**
 * What saving does, as one sentence for the unsaved-changes bar, or `null`
 * when nothing changed. A pool whose entry did not change keeps its
 * connection, as the board decides it. Both lists are in board order.
 */
export function saveEffect(saved: (Endpoint | null)[], next: (Endpoint | null)[]): string | null {
  const connects: number[] = [];
  const reconnects: number[] = [];
  const disconnects: number[] = [];
  for (let slot = 0; slot < Math.max(saved.length, next.length); slot++) {
    const was = saved[slot] ?? null;
    const now = next[slot] ?? null;
    if (!was && now) connects.push(slot);
    else if (was && !now) disconnects.push(slot);
    else if (was && now && !sameEndpoint(was, now)) reconnects.push(slot);
  }
  const parts = [
    reconnects.length ? `reconnects ${joinPools(reconnects)}` : '',
    connects.length ? `connects ${joinPools(connects)}` : '',
    disconnects.length ? `disconnects ${joinPools(disconnects)}` : '',
  ].filter(Boolean);
  if (!parts.length) return null;
  return 'Saving ' + (parts.length > 1 ? parts.slice(0, -1).join(', ') + ' and ' + parts[parts.length - 1] : parts[0]) + '.';
}
