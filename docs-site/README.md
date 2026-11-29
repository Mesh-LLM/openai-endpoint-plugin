# openai-endpoint documentation site

The public documentation site uses Nextra and Pagefind and deploys to
Cloudflare Workers. All commands run from this directory:

```console
npm ci
npm run dev
npm run build
```

`docs-site/out` is the static production output. `npm run deploy` builds it
and deploys it as a Cloudflare Workers Static Assets application with the `cf`
CLI. `npm run deploy:prebuilt` deploys an existing `out` directory without
rebuilding it. `npm run deploy:prebuilt:beta` deploys the existing output to
the beta Worker selected by Cloudflare's `beta` mode. The Worker names are
`openai-endpoint-plugin-docs` and `openai-endpoint-plugin-docs-beta`; bind
production and beta domains in `cloudflare.config.ts` when they are chosen. No
server-side rendering or runtime database is required.

Content lives in `content/`. The framework mirrors the Skippy documentation
site: Nextra 4 on Next.js App Router, static export with trailing slashes,
Pagefind search, and `cf deploy` for hosting. The repository `README.md` and
plugin sources stay the source of record for adapter behavior.
