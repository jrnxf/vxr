import "./privacy.css"

// The page's one script, which only carries the stylesheet: at build time `prerender` writes the
// whole page into privacy.html, and nothing on it changes in the browser, so it never hydrates.
export async function prerender() {
  const { html } = await import("./prerender")
  return { html: html() }
}
