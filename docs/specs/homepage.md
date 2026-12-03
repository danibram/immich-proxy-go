# Publish the project homepage

Edit the homepage in [HomePage.tsx](../../web/src/pages/HomePage.tsx).
Edit English and Spanish copy in [the English dictionary](../../web/src/i18n/en.ts) and [the Spanish dictionary](../../web/src/i18n/es.ts).
The [album demo](../../web/src/demo/AlbumDemo.tsx) uses the same gallery, viewer, and upload form as shared albums.
The demo uses bundled photos and simulates uploads in the browser.

## Preview a change

Run `npm ci` and `npm run dev` in `web/`, then open the URL Vite prints.
To check the GitHub Pages path locally, run:

```sh
cd web
npm run build -- --base /immich-proxy-go/
npm run preview -- --base /immich-proxy-go/
```

Open `http://localhost:4173/immich-proxy-go/` and try the demo.

## Publish from GitHub Actions

1. In the repository's **Settings → Pages**, set **Source** to **GitHub Actions**. The project repository already uses this setting.
2. Merge web changes into `main`. The [Project homepage workflow](../../.github/workflows/pages.yml) builds `web/` and publishes it. GitHub supplies the base path for the build.
3. Open the **Project homepage** run in the **Actions** tab. Follow the deployment link and check the page. To retry a publication, select **Run workflow** on `main`.

Homepage changes go live through GitHub Pages. Publish a new Docker image only when you need to ship a change to the proxy.
[GitHub Pages workflow documentation](https://docs.github.com/en/pages/getting-started-with-github-pages/using-custom-workflows-with-github-pages)

## Change the homepage URL

1. Publish and verify the site at the new URL.
2. Update `projectHomepageURL` in [main.go](../../proxy/cmd/server/main.go) and update the homepage links in the README and deployment guide.
3. Publish and deploy a proxy release. Check that `GET /` and `HEAD /` return the new URL in the `Location` header and that `/healthcheck` still returns `200`.

The redirect has a one-hour cache lifetime. Keep the old URL working during that window.
For deployments behind a CDN, you can redirect the exact path `/` at the CDN to avoid forwarding homepage visits to the proxy.
