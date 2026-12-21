// Headers every answer of the Worker carries. Not in index.ts: the Workers runtime reads each
// named export of the entry module as a handler, and refuses to start on a string.

/** A year of HTTPS only, for every answer of the Worker (www/_headers says the same for the static files). */
export const HSTS = 'max-age=31536000; includeSubDomains';

/**
 * Cloudflare Web Analytics, which the privacy page names: the beacon script Cloudflare adds to
 * the pages, and where it reports. Every policy that a page with the beacon gets allows both
 * (www/_headers for the static pages says the same).
 */
export const BEACON = { script: 'https://static.cloudflareinsights.com', connect: 'https://cloudflareinsights.com' };
