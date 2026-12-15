import { useEffect, useState } from 'preact/hooks';
import type { TargetedEvent } from 'preact';
import { getJSON, postJSON } from '../lib/api';
import { errMsg, toast } from '../lib/toast';
import type { Info } from '../lib/types';
import Field from './Field';

// Per-chip clock trims, kept apart from /api/config. The tuner sets one
// clock for the chain; a trim runs one chip that many MHz below it, so
// a hot or weak chip stops limiting the others. The board applies a
// change to the running chips at once and refuses a trim above 200 MHz.
const MAX_TRIM_MHZ = 200;
const MAX_TRIM_CHIPS = 8;

interface ChipTrims {
  mhz_down: number[];
}

export default function ConfigChips() {
  const [trims, setTrims] = useState<number[] | null>(null);
  const [chips, setChips] = useState(0);
  const [chainMhz, setChainMhz] = useState(0);
  const [loadError, setLoadError] = useState('');

  useEffect(() => {
    Promise.all([getJSON<ChipTrims>('/api/chip-trims'), getJSON<Info>('/api/info')])
      .then(([stored, info]) => {
        const chain = info.chains?.[0];
        setTrims(stored.mhz_down);
        setChips(Math.min(chain?.chips ?? 0, MAX_TRIM_CHIPS));
        setChainMhz(chain ? chain.frequency_khz / 1000 : 0);
      })
      .catch((error) => setLoadError('Load failed: ' + errMsg(error)));
  }, []);

  if (loadError) return <div class="msg" style={{ color: 'var(--red)' }}>{loadError}</div>;
  if (!trims) return <div class="msg">Loading…</div>;

  const setTrim = (chip: number, mhz: number) => {
    const next = trims.slice();
    next[chip] = mhz;
    setTrims(next);
  };

  const save = async (event: TargetedEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    const mhz_down = trims.map((mhz) => Math.min(MAX_TRIM_MHZ, Math.max(0, Math.round(+mhz || 0))));
    try {
      await postJSON('/api/chip-trims', { mhz_down });
      setTrims(mhz_down);
      toast.ok('Chip trims applied');
    } catch (error) {
      toast.err('Save failed', errMsg(error));
    }
  };

  const clock = (mhz: number) =>
    chainMhz ? `Runs at ${Math.max(0, chainMhz - (+mhz || 0)).toFixed(0)} MHz while the chain runs at ${chainMhz.toFixed(0)}` : 'The chain is not running';

  return (
    <>
      <h2 class="cfgTitle">Chip trims</h2>
      <div class="msg">
        Run a chip slower than the rest of the chain, in MHz below the chain clock. Use it for a chip that runs
        hotter or makes more errors than its neighbours, then watch its temperature and the dashboard error rate.
        0 to {MAX_TRIM_MHZ}. A change applies to the running chips at once. Stock firmware ignores the trims.
      </div>
      <form onSubmit={save}>
        <div class="fldRows">
          {chips === 0 ? (
            <div class="msg">No chips found on the chain yet.</div>
          ) : (
            Array.from({ length: chips }, (_, chip) => (
              <Field
                label={`Chip ${chip + 1}`}
                desc={clock(trims[chip] ?? 0)}
                unit="MHz"
                type="number"
                step="1"
                min={0}
                max={MAX_TRIM_MHZ}
                value={trims[chip] ?? 0}
                onInput={(e) => setTrim(chip, +e.currentTarget.value)}
              />
            ))
          )}
        </div>
        <button type="submit">Apply</button>
      </form>
    </>
  );
}
