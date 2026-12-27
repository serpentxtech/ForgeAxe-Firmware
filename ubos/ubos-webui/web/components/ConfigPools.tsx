import { useState } from 'preact/hooks';
import type { TargetedEvent } from 'preact';
import { saveConfig } from '../lib/api';
import { toast } from '../lib/toast';
import { POOL_COLORS, saveEffect } from '../lib/pools';
import type { Endpoint } from '../lib/pools';
import type { PoolConfig, PoolProtocol } from '../lib/types';

/** The board runs up to three pools. */
const SEATS = 3;

const ADDR_RE = /^([^:/\s]+)(?::(\d+))?$/;
const URL_RE = /^(?:(stratum2?\+tcp):\/\/)?([^/]*)(?:\/(.*))?$/;
const DEFAULT_PORT = 3333;

// The authority key travels as base58check, so the alphabet excludes
// the four ambiguous glyphs 0, O, I and l. A 32-byte payload plus its
// version and checksum bytes lands in this length range. The board owns
// checksum validation; this only rejects input that cannot be a key.
const PUBKEY_RE = /^[1-9A-HJ-NP-Za-km-z]{40,60}$/;

interface Slot {
  url: string;
  user: string;
  pass: string;
}

interface Parsed {
  sv2: boolean;
  hostport: string;
  key: string;
}

function parseUrl(url: string): Parsed {
  const match = url.trim().match(URL_RE);
  return {
    sv2: match?.[1] === 'stratum2+tcp',
    hostport: match?.[2] ?? '',
    key: match?.[3] ?? '',
  };
}

const BLANK: Slot = { url: '', user: '', pass: '' };

function initSlot(pool: PoolConfig | null | undefined): Slot {
  if (!pool) return { ...BLANK };
  const sv2 = pool.protocol && 'Sv2' in pool.protocol ? pool.protocol.Sv2 : undefined;
  const sv1 = pool.protocol && 'Sv1' in pool.protocol ? pool.protocol.Sv1 : undefined;
  const proto = sv2 ? 'stratum2+tcp' : 'stratum+tcp';
  const key = sv2?.pool_pubkey ? '/' + sv2.pool_pubkey : '';
  const addr = pool.host + (pool.port ? ':' + pool.port : '');
  return {
    url: proto + '://' + addr + key,
    user: pool.user || '',
    pass: sv1?.password || '',
  };
}

export interface ConfigPoolsProps {
  pools: (PoolConfig | null)[];
  /** The board's fee pool, shown read-only after the operator's rows. */
  fee?: PoolConfig | null;
  /** The share the fee slot takes, in thousandths, shown on its row. */
  feePermille?: number;
}

interface PoolPatch {
  host: string;
  port: number;
  user: string;
  protocol: PoolProtocol;
}

/** The entry a row saves as, or the message that says what is wrong with it. `null` is an empty row. */
function entryOf(slot: Slot): PoolPatch | string | null {
  if (!slot.url.trim()) return null;
  const parsed = parseUrl(slot.url);
  const match = parsed.hostport.match(ADDR_RE);
  if (!match) return 'This does not look like a pool address. It should read like stratum+tcp://pool.example.com:3333';
  const port = match[2] ? +match[2] : DEFAULT_PORT;
  if (port < 1 || port > 65535) return 'The port after the colon must be from 1 to 65535';
  let protocol: PoolProtocol;
  if (parsed.sv2) {
    let pool_pubkey: string | null = null;
    if (parsed.key) {
      if (!PUBKEY_RE.test(parsed.key)) return 'The pool key after the last / is not valid base58';
      pool_pubkey = parsed.key;
    }
    protocol = { Sv2: { pool_pubkey } };
  } else {
    protocol = { Sv1: { password: slot.pass || null } };
  }
  return { host: match[1], port, user: slot.user || '', protocol };
}

/** SerpentX: a saved or typed pool as the board compares it for a reconnect. */
function endpointOf(pool: { host: string; port: number; user?: string | null; protocol?: PoolProtocol | null }): Endpoint {
  const protocol = pool.protocol;
  const secret =
    protocol && 'Sv2' in protocol ? 'sv2:' + (protocol.Sv2.pool_pubkey ?? '') : 'sv1:' + ((protocol && 'Sv1' in protocol && protocol.Sv1.password) || '');
  return { host: pool.host, port: pool.port, user: pool.user || '', secret };
}

export default function ConfigPools({ pools, fee, feePermille }: ConfigPoolsProps) {
  const [slots, setSlots] = useState<Slot[]>(() => {
    const loaded = Array.from({ length: SEATS }, (_, i) => pools[i] ?? null);
    // Only the rows that hold a pool are shown, at least one; "Add a pool" opens more.
    const shown = Math.max(
      1,
      loaded.reduce((last, pool, i) => (pool ? i + 1 : last), 0)
    );
    return loaded.slice(0, shown).map(initSlot);
  });
  // SerpentX: the page as it stood before the last removal, for Undo.
  const [undo, setUndo] = useState<{ slots: Slot[]; row: number } | null>(null);
  // SerpentX: rows whose password shows as plain text.
  const [reveal, setReveal] = useState<number[]>([]);

  function patch(i: number, field: keyof Slot, value: string): void {
    setUndo(null);
    setSlots((prev) => prev.map((slot, idx) => (idx === i ? { ...slot, [field]: value } : slot)));
  }

  function move(i: number, by: -1 | 1): void {
    const j = i + by;
    if (j < 0 || j >= slots.length) return;
    setSlots((prev) => {
      const next = [...prev];
      [next[i], next[j]] = [next[j], next[i]];
      return next;
    });
    setReveal([]);
    setUndo(null);
  }

  function remove(i: number): void {
    setUndo({ slots, row: i });
    const next = slots.filter((_, idx) => idx !== i);
    setSlots(next.length ? next : [{ ...BLANK }]);
    setReveal([]);
  }

  function addPool(): void {
    if (slots.length >= SEATS) return;
    setUndo(null);
    setSlots((prev) => [...prev, { ...BLANK }]);
  }

  // SerpentX: the pools as the board would store them, to say what a save does.
  function boardView(rows: Slot[]): (Endpoint | null)[] {
    return rows
      .map(entryOf)
      .filter((entry): entry is PoolPatch => entry !== null && typeof entry !== 'string')
      .map(endpointOf);
  }
  const [base, setBase] = useState(() => boardView(slots));
  const effect = saveEffect(base, boardView(slots));

  const entries = slots.map(entryOf);
  const errors = entries.map((entry) => (typeof entry === 'string' ? entry : null));

  async function save(event: TargetedEvent<HTMLFormElement, SubmitEvent>): Promise<void> {
    event.preventDefault();
    const firstError = errors.findIndex((error) => error !== null);
    if (firstError >= 0) {
      toast.err(`Pool ${firstError + 1}: ${errors[firstError]}`);
      return;
    }
    // Row order is the priority: the board mines the first pool and fails over down the list.
    const pool = entries.filter((entry): entry is PoolPatch => entry !== null && typeof entry !== 'string');
    if (pool.length === 0) {
      toast.err('Add at least one pool address');
      return;
    }
    if (await saveConfig({ pool })) {
      setBase(boardView(slots));
      setUndo(null);
    }
  }

  return (
    <>
      <h2 class="cfgTitle">Pools</h2>
      <form onSubmit={save}>
        <section class="psec">
          <p class="poolNote">
            The miner mines the first pool and moves down the list only when it cannot reach it. Use the arrows to change the order.
          </p>
          {slots.map((slot, i) => {
            const parsed = parseUrl(slot.url);
            const error = errors[i];
            return (
              <div
                class={'pcard' + (i === 0 ? ' live' : '') + (error ? ' bad' : '')}
                key={i}
                style={{ '--pc': POOL_COLORS[i] }}
              >
                <div class="pcHead">
                  <span class="pcName">Pool {i + 1}</span>
                  <span class="pcRole">{i === 0 ? 'Mines first' : `Backup ${i}`}</span>
                  <span class="pcTools">
                    <button
                      type="button"
                      class="pcTool"
                      disabled={i === 0}
                      onClick={() => move(i, -1)}
                      aria-label={`Move pool ${i + 1} up`}
                      title="Move up. Saving a new order reconnects the pools that moved and restarts their counters."
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      class="pcTool"
                      disabled={i === slots.length - 1}
                      onClick={() => move(i, 1)}
                      aria-label={`Move pool ${i + 1} down`}
                      title="Move down. Saving a new order reconnects the pools that moved and restarts their counters."
                    >
                      ↓
                    </button>
                    <button
                      type="button"
                      class="pcTool"
                      onClick={() => remove(i)}
                      aria-label={`Remove pool ${i + 1}`}
                      title="Remove"
                    >
                      ✕
                    </button>
                  </span>
                </div>
                <div class="pcFields">
                  <div class="fld pcUrl">
                    <label for={`pool${i}url`}>Pool address</label>
                    <input
                      id={`pool${i}url`}
                      class="poolInp"
                      value={slot.url}
                      onInput={(e) => patch(i, 'url', e.currentTarget.value)}
                      placeholder="stratum+tcp://pool.example.com:3333"
                    />
                    <small class="pcHint">
                      From your pool's "connect" page. Port 3333 is used when none is given. A Stratum V2 pool
                      reads stratum2+tcp://host:port/pubkey.
                    </small>
                  </div>
                  <div class="fld">
                    <label for={`pool${i}user`}>Worker name</label>
                    <input
                      id={`pool${i}user`}
                      class="poolInp"
                      value={slot.user}
                      onInput={(e) => patch(i, 'user', e.currentTarget.value)}
                      placeholder="wallet-or-account.worker"
                    />
                    <small class="pcHint">Usually your account name or wallet address, then a dot and a name for this miner.</small>
                  </div>
                  <div class="fld">
                    <label for={`pool${i}pass`}>Password</label>
                    {parsed.sv2 && !parsed.key ? (
                      <span class="poolTrust">Trust pool (skip authority check)</span>
                    ) : (
                      // Sv2 carries no password, so its box stays empty and offers no hint.
                      <span class="passWrap">
                        <input
                          id={`pool${i}pass`}
                          class="poolInp"
                          // Preact types a password input apart from a text one; the
                          // element takes either at run time.
                          type={(reveal.includes(i) ? 'text' : 'password') as 'text'}
                          value={parsed.sv2 ? '' : slot.pass}
                          onInput={(e) => patch(i, 'pass', e.currentTarget.value)}
                          placeholder={parsed.sv2 ? '' : 'x'}
                          disabled={parsed.sv2}
                        />
                        {!parsed.sv2 && (
                          <button
                            type="button"
                            class="linkBtn passShow"
                            onClick={() => setReveal((prev) => (prev.includes(i) ? prev.filter((row) => row !== i) : [...prev, i]))}
                            aria-label={reveal.includes(i) ? `Hide pool ${i + 1} password` : `Show pool ${i + 1} password`}
                          >
                            {reveal.includes(i) ? 'Hide' : 'Show'}
                          </button>
                        )}
                      </span>
                    )}
                    <small class="pcHint">
                      {parsed.sv2 ? 'Stratum V2 pools use no password.' : 'Most pools accept anything. Leave it blank if unsure.'}
                    </small>
                  </div>
                </div>
                {error && <p class="pcErr">{error}</p>}
              </div>
            );
          })}
          {undo && (
            <p class="pcUndo">
              Pool {undo.row + 1} removed.{' '}
              <button
                type="button"
                class="linkBtn"
                onClick={() => {
                  setSlots(undo.slots);
                  setUndo(null);
                }}
              >
                Undo
              </button>
            </p>
          )}
          {slots.length < SEATS && (
            <button type="button" class="pcAdd" onClick={addPool}>
              + Add a pool
            </button>
          )}
          {fee && (
            <div class="pcard fee">
              <div class="pcHead">
                <span class="pcName">Dev fee</span>
                <span class="pcRole">{feePermille != null && `${feePermille / 10} % `}fixed share, not editable</span>
              </div>
              <div class="pcFields">
                <input class="poolInp" value={initSlot(fee).url} disabled />
                <input class="poolInp" value={fee.user} disabled />
              </div>
            </div>
          )}
        </section>

        <div class={'saveBar' + (effect ? ' dirty' : '')}>
          <span class="saveMsg">{effect ? `Unsaved changes. ${effect}` : 'No unsaved changes.'}</span>
          <button type="submit">Save pools</button>
        </div>
      </form>
    </>
  );
}
