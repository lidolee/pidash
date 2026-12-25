/* optimistic.js – a choice is shown at once and sent afterwards. If the command fails, only what it
   changed goes back: what someone chose meanwhile, or the server reported, stays. */
import { api } from "./api.js";

/** The fields of `target` that `change` names, as they are now; one that is missing stays missing. */
const fieldsOf = (target, change) => Object.fromEntries(Object.keys(change).filter(k => k in target).map(k => [k, target[k]]));

const running = new WeakMap();   // target -> its commands without an answer, oldest first

/** Puts `change` into `target`. The function it returns takes the answer: whether the command worked. */
function show(target, change){
  const mine = { change: { ...change }, before: fieldsOf(target, change) };
  const all = running.get(target) || [];
  running.set(target, all);
  all.push(mine);
  Object.assign(target, change);
  return ok => {
    const at = all.indexOf(mine), older = all.slice(0, at), newer = all.slice(at + 1);
    all.splice(at, 1);
    for (const k in mine.change){
      // The server has accepted this value: a failure of an older command no longer counts here.
      if (ok){ for (const c of older) delete c.change[k]; continue; }
      // The next command for the field remembers the refused value as the one from before it.
      const next = newer.find(c => k in c.change), holder = next ? next.before : target;
      if (holder[k] !== mine.change[k]) continue;
      if (k in mine.before) holder[k] = mine.before[k]; else delete holder[k];
    }
  };
}

/** Shows `changes` ([target, fields] pairs), then sends them; `send` says whether it worked. `polls`
 *  are requests (keys of api.getLatest) whose late answer would bring back the state from before. */
export async function showThenSend(changes, { paint, send, polls = [] }){
  polls.forEach(api.cancel);
  const answered = changes.map(([target, change]) => show(target, change));
  paint();
  const ok = await send();
  for (const f of answered) f(ok);
  if (!ok) paint();
  return ok;
}
