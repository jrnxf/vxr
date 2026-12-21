import type { ComponentChildren } from "preact"

/** Where questions, export requests and delete requests go. */
export const CONTACT = "colby@jrnxf.co"

/** The day this text last changed. */
export const UPDATED = "2026-12-21"

/** One kind of data: what it is, why vxr keeps it, and for how long. */
function Row(props: {
  id: string
  what: ComponentChildren
  why: ComponentChildren
  keep: ComponentChildren
}) {
  return (
    <div class="row" id={props.id}>
      <dt>{props.what}</dt>
      <dd>
        <p>{props.why}</p>
        <p class="keep">
          <span class="label">Kept</span> {props.keep}
        </p>
      </dd>
    </div>
  )
}

// What vxr stores, for how long, who processes it, how to export or delete it, and the cloud
// library's terms. The retention below is what the Worker makes true: Better Auth's session
// expiry, the sign-in link's 10 minutes, and the daily cleanup (worker/cleanup.ts).
export function Privacy() {
  const mail = `mailto:${CONTACT}`
  return (
    <main>
      <a class="brand" href="/">
        <img src="/favicon.svg" alt="" width="28" height="28" />
        <span>vxr</span>
      </a>

      <h1>Privacy and terms</h1>
      <p class="muted">Last updated {UPDATED}.</p>

      <section id="short">
        <h2>In short</h2>
        <ul>
          <li>
            The editor needs no account. Without one, your scenes stay in your
            browser or on your disk, and vxr never sees them.
          </li>
          <li>
            If you sign in, vxr keeps your email address, your scenes in the
            cloud library, and your IP address and browser while you stay signed
            in.
          </li>
          <li>vxr shows no ads, sells no data and sets no tracking cookies.</li>
          <li>
            You can export your library and delete your account at any time,
            from the account menu in the editor.
          </li>
        </ul>
      </section>

      <section id="stored">
        <h2>What vxr stores, and for how long</h2>
        <dl>
          <Row
            id="stored-account"
            what="Your account"
            why="Your email address, and when you made the account. It is the only way to sign in."
            keep="until you delete the account."
          />
          <Row
            id="stored-sessions"
            what="Sessions"
            why="A record for each device you are signed in on, with its IP address and browser. It keeps you signed in."
            keep="until you sign out, or 60 days after you last used vxr on that device. The daily cleanup deletes expired sessions."
          />
          <Row
            id="stored-sign-in"
            what="Sign-in emails"
            why="The link and the code in a sign-in email, and the address it went to."
            keep="10 minutes, or until you use them. The daily cleanup deletes expired ones."
          />
          <Row
            id="stored-limits"
            what="Abuse limits"
            why="Each sign-in email asked for (the address, the IP address and the time), and a count of requests per IP address. They limit how many emails and requests one person can send."
            keep="one day. The daily cleanup deletes older records, so a record can stay up to two days."
          />
          <Row
            id="stored-library"
            what="Your cloud library"
            why="The scenes you save to the library (.vox files), their names, sizes and thumbnails, and the two versions before the newest of each."
            keep="until you delete the scene or the account."
          />
          <Row
            id="stored-links"
            what="Public links"
            why="A snapshot and a picture of each scene you publish. Anybody with the link can see it, and download it if you allow that."
            keep="until you unpublish it, or delete the scene or the account."
          />
          <Row
            id="stored-logs"
            what="Server logs"
            why="Cloudflare logs each request to the account and library server and each error. A log line can hold your IP address and the page you asked for. vxr reads them only to fix faults."
            keep="up to 7 days."
          />
        </dl>
        <p>
          In the browser, the editor keeps your scenes, drafts and settings in
          your browser's own storage. They do not leave your device unless you
          save them to the cloud library. The desktop app keeps its sign-in in
          the system keychain.
        </p>
      </section>

      <section id="embeds">
        <h2>Pages with a vxr embed</h2>
        <p>
          A page with a <code>&lt;voxel-scene&gt;</code> tag loads the viewer
          from vxr.jrnxf.co. So each visitor of that page sends vxr.jrnxf.co a
          request, with their IP address and, as the referrer, the address of
          the page. That request is in Cloudflare's logs only. vxr keeps no
          record of these visitors and sets no cookie. The scene itself comes
          from the page's own site, not from vxr.
        </p>
      </section>

      <section id="analytics">
        <h2>Visitor counts</h2>
        <p>
          The site counts visits with{" "}
          <a href="https://www.cloudflare.com/web-analytics/">
            Cloudflare Web Analytics
          </a>
          : a small script from static.cloudflareinsights.com reports the page,
          the referrer, the browser and how fast the page loaded. Cloudflare
          says it uses no cookies and no local storage, and does not fingerprint
          visitors.
        </p>
      </section>

      <section id="processors">
        <h2>Who processes it</h2>
        <ul>
          <li>
            <strong>Cloudflare</strong> hosts the site, the server, the database
            and the stored scenes, keeps the logs, runs Web Analytics, and runs
            Turnstile, the check that a sign-in comes from a person. Turnstile
            looks at your browser when you ask for a sign-in email.{" "}
            <a href="https://www.cloudflare.com/privacypolicy/">
              Cloudflare's privacy policy
            </a>
            .
          </li>
          <li>
            <strong>Resend</strong> sends the sign-in emails, so it gets your
            email address and the email.{" "}
            <a href="https://resend.com/legal/privacy-policy">
              Resend's privacy policy
            </a>
            .
          </li>
          <li>
            <strong>Your AI provider</strong>, only if you use the assistant:
            the editor sends your request and facts about the open scene from
            your device straight to the provider you chose (Anthropic, OpenAI or
            OpenRouter), with your own key. vxr does not see them.
          </li>
        </ul>
      </section>

      <section id="rights">
        <h2>Export and delete</h2>
        <ul>
          <li>
            <strong>Export:</strong> in the editor, open the account menu and
            choose Export library. You get every scene of the library as a .vox
            file, in one zip.
          </li>
          <li>
            <strong>Delete:</strong> in the account menu, choose Delete account.
            It deletes the account, its sessions, its library and its public
            links at once. The abuse limits and the logs then age out as above.
          </li>
          <li>
            For a copy of anything else vxr keeps about you, or any question,
            email <a href={mail}>{CONTACT}</a>.
          </li>
        </ul>
      </section>

      <section id="terms">
        <h2>Terms for the cloud library</h2>
        <ul>
          <li>
            Do not use the library or public links for anything illegal, for
            abuse or spam, or to share what you have no right to share.
          </li>
          <li>
            vxr is free and comes with no warranty. A service fault can lose
            data, so keep your own copies.
          </li>
          <li>
            vxr may remove content or close an account that breaks these terms,
            and may change or end the service.
          </li>
        </ul>
      </section>

      <section id="contact">
        <h2>Contact</h2>
        <p>
          Email <a href={mail}>{CONTACT}</a>. The source code is open:{" "}
          <a href="https://github.com/jrnxf/vxr">github.com/jrnxf/vxr</a>.
        </p>
      </section>

      <footer>
        <a href="/">Open the editor</a>
        <a href="/account">Account</a>
      </footer>
    </main>
  )
}
