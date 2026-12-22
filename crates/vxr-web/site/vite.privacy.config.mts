import { preact } from "@preact/preset-vite"
import { createLogger, defineConfig } from "vite"

// The fonts are in dist/fonts (build copies them there); see vite.config.mts.
const logger = createLogger()
const warn = logger.warn
const warnOnce = logger.warnOnce
logger.warn = (msg, options) => {
  if (!msg.includes("fonts/")) warn(msg, options)
}
logger.warnOnce = (msg, options) => {
  if (!msg.includes("fonts/")) warnOnce(msg, options)
}

// The privacy page, pre-rendered into dist/privacy.html, which Cloudflare serves at /privacy.
// A third build next to the landing page's (vite.config.mts) and the account page's
// (vite.account.config.mts): same plugin and output folder, its own HTML entry.
export default defineConfig({
  customLogger: logger,
  plugins: [preact({ prerender: { enabled: true, renderTarget: "#root" } })],
  publicDir: false,
  build: {
    outDir: "../dist",
    emptyOutDir: false,
    target: "es2022",
    modulePreload: { polyfill: false },
    rollupOptions: { input: "privacy.html" },
  },
})
