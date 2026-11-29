# Bluegrain website contribution

`product.json` supplies this product's catalog card and `/whatsapp.html` page.
`assets/` contains official WhatsApp vector branding. The website renders the
shared card/page templates; this repository supplies data, not executable HTML.

Status remains `coming-soon`: the implementation is a beta candidate, and hosted
release and client verification are pending. Review release evidence before
changing availability.

From the sibling website checkout:

```sh
npm ci --ignore-scripts
python3 tools/validate_product.py ../mcp-whatsup/.bluegrain
```

The contract is `contracts/product.schema.json` in `bluegrain-private/bluegrain.org`.
Its `docs/PRODUCT_CONTRIBUTIONS.md` documents all fields, safe SVG requirements,
and the pinned import process. `templates/product/validate-product.yml.example`
provides producer CI after a reviewed website contract commit is available.

After committing this bundle, the website maintainer imports its full commit SHA.
The current website copy is an explicitly marked local draft. Changes here do not
automatically deploy the website.

The icon and wordmark were obtained from https://www.whatsapp.com/ and retain the
official shapes. Use these assets only to identify the WhatsApp integration.
