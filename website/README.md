# Website

A static website made from the Markdown files in this repository. The result is
plain HTML, CSS and JavaScript without external requests, so any web host can
serve it, at the root of a domain or in a subfolder.

```sh
cd website
hoistpm ci            # or npm ci
hoistpm run build     # writes dist/
hoistpm run preview   # builds, then serves http://localhost:8080
```

| File | Purpose |
|---|---|
| `site.json` | Set `repository` to the GitHub URL to get links to the source |
| `build.mjs` | List of pages, Markdown to HTML, search index, link check |
| `src/home.mjs` | Home page. The numbers come from `docs/benchmarks.md` |
| `src/crates.mjs` | The picture on the home page |
| `src/style.css`, `src/app.js` | Design, search, copy buttons |

The build fails on a broken link. To add a page, write it in `docs` and add it to
the list in `build.mjs`.

## Publish it

- **GitHub Pages:** in the repository settings, set the source of Pages to
  "GitHub Actions". `.github/workflows/website.yml` publishes every change on
  `main`.
- **Any other host:** upload the contents of `dist`.
