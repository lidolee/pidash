/* tick.js – recurring work, only while the tab is visible. On return every job runs once at once
   instead of waiting for its next cycle. */

const jobs = [];

function arm(job){
  clearTimeout(job.timer);
  if (!document.hidden) job.timer = setTimeout(() => run(job), job.ms);
}
async function run(job){
  try { if (job.when()) await job.fn(); } catch(_e){ /* next cycle */ }
  arm(job);
}

/** `fn` every `ms` while the tab is visible and `when()` holds. The next cycle starts only after the
 *  previous one has finished. */
export function every(ms, fn, when = () => true){
  const job = { ms, fn, when, timer: null };
  jobs.push(job);
  arm(job);
}

document.addEventListener("visibilitychange", () => {
  for (const job of jobs){ clearTimeout(job.timer); if (!document.hidden) run(job); }
});
