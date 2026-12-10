# Hosting Bot Admin

A Windows desktop app for Hosting Bot staff. It talks only to the billing panel's staff
API (`/api/v1`), never to the database.

## What it does

- **Clients:** search (from the title bar too), details, credit, services, recent invoices
  and tickets; edit name, company, phone and status; start a new invoice.
- **Services:** filter by status; details (IPs, price, next due, OS, data center, options);
  edit label, billing status, cycle, price and next due date; start, restart, stop or
  force off; suspend with a reason, and unsuspend.
- **Invoices:** filter by status; items, tax, totals, balance and payments; edit the due
  date and notes; add and remove lines on unpaid invoices; record a manual payment;
  cancel; create a new invoice.
- **Tickets:** "needs a reply" queue and status filters, the thread, reply, change status,
  assign to yourself. Replies are posted as you.
- **Orders:** held, pending and all orders; release a hold, accept, cancel, or cancel as
  fraud.
- Lists load 100 at a time, with **Load more** for the rest. They and the sidebar counts
  refresh every 45 seconds.
- Power actions, suspending, order decisions and cancelling an invoice ask for
  confirmation first.
- **Notifications:** a Windows notification for each new ticket, client reply and held
  order, checked every minute, also while the window is hidden.
- **Tray:** closing the window keeps the app running in the tray (click the icon to open
  it, right-click → Quit). Both can be turned off under the gear at the bottom of the
  sidebar.
- **Updates:** when staff publish a newer build in the panel, the app offers to install it
  and restart.

It uses the panel's own colours and follows the Windows light or dark setting. Text is in
Segoe UI, loaded from Windows at startup (not shipped with the app); icons are Phosphor
(MIT, via the egui-phosphor crate). The window draws its own title bar: drag it to move or
snap, double-click to maximise, and resize from any edge.

## Signing in

1. Enter the panel's address (`https://…`) and click **Sign in with the panel**.
2. Your browser opens the panel's **Sign in the desktop app** page. Sign in as usual
   (two-factor and "confirm it's you" included), check the code matches the one the app
   shows, and approve.
3. The app signs in. Its key acts as you, with what your permission group allows, for 30
   days. It's listed under Admin → API keys as "Desktop app: <computer>", where it can be
   revoked.

The key is kept in Windows Credential Manager, under `billing-admin`. Sign out removes it.
When the key expires or is revoked, the app asks you to sign in again. The panel address
and preferences are kept in `%APPDATA%\billing-admin\settings.json`.

**Use an API key instead** on the sign-in screen takes a key made under Admin → API keys,
for panels without browser sign-in. Give it the scopes for what you'll do: `clients:*`,
`services:*`, `invoices:*`, `tickets:*`, `orders:*` (read and write).

## Building

Needs Rust (stable) and the Microsoft C++ Build Tools ("Desktop development with C++").

```powershell
cargo run                # debug build, with a console for errors
cargo build --release    # target\release\billing-admin.exe
```

The release exe is self-contained (about 13 MB): copy it anywhere and run it.

To check the app against a panel (every endpoint it uses, decoded with its own types):

```powershell
$env:PANEL_URL="http://localhost:3001"; $env:PANEL_KEY="bp_live_…"; cargo test -- --include-ignored
```

## Releasing

1. Raise `version` in `Cargo.toml`, commit, and push a matching tag (`git tag v0.3.0`,
   `git push --tags`).
2. GitHub Actions (`.github/workflows/build.yml`) tests, builds and makes a GitHub release
   with `HostingBotAdmin-<version>.exe` and its SHA-256.
3. In the panel, Admin → Desktop app → Publish: upload that .exe with the same version.
   Running copies offer it on their next start (and every 6 hours).

The exe isn't code-signed unless the repository has the secrets `WINDOWS_CERT_PFX`
(the certificate's .pfx file, base64-encoded) and `WINDOWS_CERT_PASSWORD`. Without
them, Windows SmartScreen warns the first time a new build runs.

## Talking to the panel

The app relies on `/api/v1` as it is today (see the panel's `lib/api/routes.ts`), plus
`/api/app-sign-in` for browser sign-in. Changes to the panel's API should only add fields
and endpoints; anything that removes or renames one breaks installed copies of this app.
