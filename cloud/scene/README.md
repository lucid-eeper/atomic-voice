# Inside the chain (3D scene)

Source of `public/build3d.js`, the scroll-driven 3D section on the home page.

Build (three.js 0.188 and esbuild, from this folder):

    npm i --no-save three@0.188.0 esbuild
    npx esbuild entry.js --bundle --minify --format=iife --target=es2020 --legal-comments=eof --outfile=../public/build3d.js

The site's CSP allows only same-origin scripts, so three.js is bundled in, not loaded from a CDN.
