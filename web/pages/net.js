/* net.js – requests with a timeout, and polling without overlap (dashboard).

   The kiosk runs for weeks without a reload: a hanging connection must neither block a timer
   nor overwrite newer data with old data later. */

/** Default timeout: just above the server's own 20 s limit (src/router.rs), so the browser never
 *  aborts a response the server would still deliver. */
export const TIMEOUT_MS=25000;

/** Runs `fn(signal)` and aborts after `ms`, including reading the body. */
export async function withTimeout(ms, fn){
  const ctl=new AbortController();
  const timer=setTimeout(()=>ctl.abort(),ms);
  try{ return await fn(ctl.signal); }
  catch(e){ throw ctl.signal.aborted?new Error("no answer after "+Math.round(ms/1000)+" s"):e; }
  finally{ clearTimeout(timer); }
}

/* Contact with the device: every response and every push message counts. Silence alone means
   nothing (this device may have slept), a request must have failed too. Anything shorter than
   SILENT_MS is a restart of the service. Date.now() as in push.js. */
const SILENT_MS=25000;
let heardAt=Date.now(), missed=false;
export function heardDevice(){ heardAt=Date.now(); missed=false; }
/** For how many ms the device has not answered; 0 = contact. */
export function silentFor(){
  const ms=Math.abs(Date.now()-heardAt);
  return missed&&ms>=SILENT_MS?ms:0;
}

/** Not (or no longer) paired: the login page shows a code. It gets this page's query along, to come back
 *  with the same room and mode (login.js, wallPage). */
const toPairing=()=>location.replace("/login?screen"+location.search.replace("?","&"));

/** GET + JSON with a timeout. `mustBeOk`: responses outside 2xx are an error (otherwise the body
 *  only has to be JSON). */
export function getJson(url, opts){
  const o=opts||{};
  return withTimeout(o.timeoutMs||TIMEOUT_MS, async signal=>{
    const r=await fetch(url,{cache:"no-store",signal}).catch(e=>{ missed=true; throw e; });
    heardDevice();
    if(r.status===401) toPairing();
    if(o.mustBeOk&&!r.ok) throw new Error("HTTP "+r.status);
    return r.json();
  });
}

/**
 * At most one run of `fn` at a time, so no response can be overtaken. A call in the meantime
 * (next tick) is dropped and returns the current run. `.fresh(…)` instead queues exactly one
 * more run, for occasions when the running request may already be outdated.
 */
export function singleFlight(fn){
  let running=null, queued=null;
  function start(args){
    const p=Promise.resolve().then(()=>fn(...args)).finally(()=>{
      running=null;
      if(queued){ const next=queued; queued=null; start(next); }
    });
    running=p;
    return p;
  }
  const run=(...args)=>running||start(args);
  run.fresh=(...args)=>{
    if(!running) return start(args);
    queued=args;
    return running;
  };
  return run;
}
