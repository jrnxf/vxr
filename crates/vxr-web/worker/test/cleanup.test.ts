import { createScheduledController, createExecutionContext, waitOnExecutionContext } from 'cloudflare:test';
import { env } from 'cloudflare:workers';
import { describe, expect, it } from 'vitest';

import { KEEP_LOGS } from '../cleanup';
import worker from '../index';
import { World } from './helpers';

const DAY = 86400_000;
const count = async (sql: string, ...args: unknown[]) =>
  (
    await env.DB.prepare(sql)
      .bind(...args)
      .first<{ n: number }>()
  )?.n ?? 0;

/** Runs the Worker's scheduled handler as the cron trigger would, at `now`. */
async function cron(now: number) {
  const ctx = createExecutionContext();
  worker.scheduled(createScheduledController({ scheduledTime: now, cron: '17 3 * * *' }), env, ctx);
  await waitOnExecutionContext(ctx);
}

describe('the daily cleanup', () => {
  it('deletes what has done its job and keeps what is still in use', async () => {
    const w = new World();
    // Two people sign in by code: each sign-in leaves a session, an email log row, rate limit
    // records and a used code. One of them also asks for a link and never opens it.
    const kept = w.client('192.0.2.21');
    expect((await kept.codeSignIn('kept@example.com')).status).toBe(200);
    const gone = w.client('192.0.2.22');
    expect((await gone.codeSignIn('gone@example.com')).status).toBe(200);
    expect((await gone.askLink('gone@example.com')).status).toBe(200);
    const goneId = (await gone.me()).user.id;
    const now = Date.now();

    // The cron runs 60 days and an hour later. The kept session was used a day before then,
    // which moved its expiry on (Better Auth does that on use), and the kept email was sent
    // an hour before.
    const later = now + 61 * DAY;
    await env.DB.prepare('update session set "expiresAt" = ? where "userId" != ?')
      .bind(new Date(later + 59 * DAY).toISOString(), goneId)
      .run();
    await env.DB.prepare('insert into mail_log (email, ip, at, app) values (?, ?, ?, 0)')
      .bind('kept@example.com', '192.0.2.21', later - 3600_000)
      .run();
    await env.DB.prepare('update "rateLimit" set "lastRequest" = ? where key like ?')
      .bind(later - 3600_000, '192.0.2.21|%')
      .run();
    const keptLimits = await count('select count(*) as n from "rateLimit" where key like ?', '192.0.2.21|%');
    expect(keptLimits).toBeGreaterThan(0);

    await cron(later);

    expect(await count('select count(*) as n from session where "userId" = ?', goneId)).toBe(0);
    expect(await count('select count(*) as n from session')).toBe(1);
    expect((await kept.me()).user.email).toBe('kept@example.com');
    expect((await gone.me()).user).toBeNull();
    // The unopened link and code expired 10 minutes after the email.
    expect(await count('select count(*) as n from verification')).toBe(0);
    expect(await count('select count(*) as n from mail_log where at < ?', later - KEEP_LOGS)).toBe(0);
    expect(await count('select count(*) as n from mail_log')).toBe(1);
    expect(await count('select count(*) as n from "rateLimit"')).toBe(keptLimits);
    // The account itself and its library are not the cleanup's to touch.
    expect(await count('select count(*) as n from "user" where id = ?', goneId)).toBe(1);
  });

  it('leaves a fresh sign-in alone', async () => {
    const w = new World();
    const c = w.client('192.0.2.23');
    expect((await c.askLink('fresh@example.com')).status).toBe(200);
    const before = await count('select count(*) as n from verification');
    await cron(Date.now());
    expect(await count('select count(*) as n from verification')).toBe(before);
    // The code mailed a moment ago still signs in.
    expect((await c.enterCode('fresh@example.com', w.code('fresh@example.com'))).status).toBe(200);
  });
});
