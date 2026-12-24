# Connecting Google Calendar

This is optional. The simple way is the secret iCal link of a calendar, under **Settings → Calendars**. Connecting the account
instead brings in all its calendars at once and can be revoked at Google.

Set it up once. After that, one click on **Google** under **Settings → Calendars** is enough, and all
calendars of the account appear by themselves. PiDash can only read them.

It works with private accounts (Gmail) and company accounts (Google Workspace), also several
side by side. You need a computer and a Google Account.

## 1. Upload the relay page

After you agree, Google only sends you back to an address on the internet, not to a device at
home. So you need a small page that passes you on to your PiDash. It is ready: the folder
[`relay/`](../relay). It runs in your browser and sends nothing to its server itself. Google's
answer arrives at the page as part of its address, so the service that hosts the page receives
the one-time code in it; [SECURITY.md](../SECURITY.md#the-relay-page) says why the code alone is
of no use.

PiDash learns the address of your page from the file you download in step 2: it takes the first
https address under `redirect_uris`. There is no other setting for it. From then on the same page
also serves “Use my location” in the setup, in place of
`https://pidash-connect.pages.dev/`, the copy that the maintainer of PiDash runs and that a device
without the file uses for the location.

Choose a free place:

| | Pro | Con |
|---|---|---|
| **Cloudflare Pages** (recommended) | Supports the `_headers` file with the strict headers; upload with the mouse | Needs a Cloudflare account |
| **GitHub Pages** | Handy if you already have a GitHub account | Ignores `_headers`: only the rules inside the page apply |

- **Cloudflare Pages:** Make a folder that contains only `index.html` and `_headers` from
  `relay/`. Then **Workers & Pages → Create application → Get started → Drag and drop your
  files**, enter a name, drop the folder, **Deploy**.
- **GitHub Pages:** Create a new public repository and upload `index.html`. Then **Settings →
  Pages**, branch `main`, **Save**.

Open the address you get. It says “This page connects PiDash on your home network with
Google.” Write the address down exactly as the address bar shows it now, **including the `/`
at the end**, for example `https://your-name.pages.dev/`.

On Cloudflare, `curl -I https://your-name.pages.dev/` shows whether the headers are there: you
must see a `content-security-policy` line.

> Whoever can change this page can sneak into the connection. Protect the account it lives in
> with two-step verification.

## 2. Create the app at Google

Everything on <https://console.cloud.google.com>.

1. Click the project picker at the top, **New project**, name `PiDash`, **Create**. Then select
   the project.
2. **APIs & Services → Library**, search for `Google Calendar API`, **Enable**.
3. **Google Auth platform → Branding → Get started**: name `PiDash`, your email address,
   **Next**. Under **Audience** choose **External**, **Next**. Your email address again,
   **Next**, agree to the policy, **Continue**, **Create**.
4. **Audience → Publish app**, confirm. The status must now be **In production**. **Do not
   leave it on “Testing”**, or the connection ends after 7 days.
5. **Clients → Create client**, application type **Web application**, name `PiDash`. Under
   **Authorized redirect URIs → Add URI** enter the address from step 1, **Create**.
6. Download the **JSON** file right away. It contains a secret: do not send or upload it.

## 3. Put the file on the device

From your computer (adjust file name, user and address; on the Raspberry Pi image the user is `root` and `sudo` is not needed):

```sh
scp client_secret_….json user@pidash.local:google.json
ssh user@pidash.local
sudo install -o root -g pidash -m 0640 google.json /etc/pidash/google.json
rm google.json
sudo systemctl restart pidash
```

Then delete the file on your computer too.

## 4. Connect

1. In PiDash, **Settings → Calendars → Google** (or the “calendar” step of the setup). Enter your PiDash password if it asks.
2. The relay page shows the address of your PiDash. If it is right, click **Continue to
   PiDash**. It asks only once per browser and address.
3. Choose your Google Account. Google warns that it hasn’t verified this app. That is correct
   here: the app is your own. Click **Advanced**, then **Go to PiDash (unsafe)**. Only do this
   if you have just clicked “Google” yourself.
4. Tick **both** permissions and continue.

For a second account, click **Google** again.

## Good to know

- **How long does the connection last?** The 7 days apply only to “Testing” [1]. Google names no
  fixed limit for “In production”. The connection ends if you revoke it, if it is not used for
  six months, or if a company blocks it [1]. PiDash uses it all the time.
- **How many people?** At most 100 without a review by Google. The number counts over the whole
  lifetime of the project and can’t be reset [2]. Below 100 people no review is needed [3].
- **Advanced Protection:** Accounts in the Advanced Protection Program only let verified apps
  access sensitive data [4]. Use a calendar link there.
- **Company account blocked?** By default Google Workspace allows third-party apps [5]. The
  administrator can block them or restrict Calendar, and then has to allow PiDash: Admin
  console, **Security → Access and data control → API controls → Manage App Access →
  Configure new app**, search for the **client ID** (in the file from step 2), then choose
  **Trusted**, or **Specific Google data** with the [three scopes](#permissions) [5].
- **Does Google only open the steps for a link?** Then PiDash can’t find or read the file:
  `journalctl -u pidash | grep -i google`.
- **`redirect_uri_mismatch`:** The address at Google is not exactly the one of the page; often
  just the `/` at the end is missing.
- **Several redirect URIs in the client?** PiDash uses the first one that starts with `https://`
  and has neither `?` nor `#`. Without such an address it does not offer Google and logs
  “the Google client file lacks the https address of the relay page”.
- **Another place for the file:** the environment variable
  [`PIDASH_GOOGLE_CLIENT`](configuration.md#environment-variables).

## Permissions

```
openid
https://www.googleapis.com/auth/calendar.calendarlist.readonly
https://www.googleapis.com/auth/calendar.events.readonly
```

## Sources

Read in December 2026.

1. [Refresh token expiration](https://developers.google.com/identity/protocols/oauth2#expiration)
2. [Manage App Audience](https://support.google.com/cloud/answer/15549945)
3. [When is verification not needed](https://support.google.com/cloud/answer/13464323)
4. [Advanced Protection](https://support.google.com/accounts/answer/7539956)
5. [Control which apps access Google Workspace data](https://knowledge.workspace.google.com/admin/apps/control-which-apps-access-google-workspace-data),
   [Unverified third-party apps](https://knowledge.workspace.google.com/admin/apps/authorize-unverified-third-party-apps)
6. Warning screen: [Unverified apps](https://support.google.com/cloud/answer/7454865),
   [how to continue](https://developers.google.com/nest/device-access/reference/errors/authorization)
7. Menu names: [consent](https://developers.google.com/workspace/guides/configure-oauth-consent),
   [client](https://developers.google.com/workspace/guides/create-credentials),
   [API](https://developers.google.com/workspace/guides/enable-apis)
