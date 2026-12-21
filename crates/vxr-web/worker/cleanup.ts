// The daily cleanup (the cron trigger in wrangler.jsonc): it deletes the rows that hold an email
// address or an IP address once they have done their job, so the retention the privacy page
// (site/src/privacy/) states is true.
//
//   session       IP address and browser   once it has expired (60 days after its last use)
//   verification  sign-in link and code    once it has expired (10 minutes after the email)
//   mail_log      address, IP, time        a day after the email (the email limits count a day)
//   rateLimit     IP and path, count       a day after its last request (the longest window is 10 minutes)
//
// The Worker already drops some of these on its own (a used link, a sign-out, the email log
// at the next email); this catches the rows nothing else would ever touch.
import type { Env } from './index';

/** How long the email log and the rate limit records stay, in milliseconds. */
export const KEEP_LOGS = 86400_000;

/** Rows each table lost. */
export interface Cleaned {
  session: number;
  verification: number;
  mail_log: number;
  rateLimit: number;
}

/** Deletes what is past its time at `now` (milliseconds since the epoch). */
export async function cleanup(db: D1Database, now: number): Promise<Cleaned> {
  // Better Auth keeps its dates as ISO strings (`2026-12-21T22:41:54.083Z`), which sort as text.
  const iso = new Date(now).toISOString();
  const [session, verification, mail, limits] = await db.batch([
    db.prepare('delete from session where "expiresAt" < ?').bind(iso),
    db.prepare('delete from verification where "expiresAt" < ?').bind(iso),
    db.prepare('delete from mail_log where at < ?').bind(now - KEEP_LOGS),
    db.prepare('delete from "rateLimit" where "lastRequest" < ?').bind(now - KEEP_LOGS),
  ]);
  return {
    session: session.meta.changes,
    verification: verification.meta.changes,
    mail_log: mail.meta.changes,
    rateLimit: limits.meta.changes,
  };
}

/** The scheduled handler: one cleanup, and one log line that says what went. */
export async function scheduled(env: Env, now: number): Promise<void> {
  const gone = await cleanup(env.DB, now);
  console.log(`vxr worker: the daily cleanup deleted ${JSON.stringify(gone)}`);
}
