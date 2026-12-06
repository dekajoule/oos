# noVNC for the web remote

`novnc.min.js.gz` is [noVNC](https://github.com/novnc/noVNC) 1.7.0 (`@novnc/novnc` on npm, MPL-2.0, `LICENSE.txt`
here): `core/rfb.js` and everything it imports, as one minified ES module, gzip. Nothing in it is changed; a comment
on its first line names it, its licence and where its source is (MPL-2.0 3.2).
`ui/src/vnc.rs` puts it into the program (`include_bytes!`) and serves it as `/novnc.js` for the page at `/vnc`;
the server side is `ui/src/vnc.rs`.

| | bytes |
|---|---|
| npm package, unpacked | 634 905 |
| one minified module, with its first line | 188 914 |
| gzip, as it lies in the program | 56 970 |

## Making it again

In an empty directory, with Node:

```sh
npm i --ignore-scripts @novnc/novnc@1.7.0 esbuild@0.28.2
npx esbuild node_modules/@novnc/novnc/core/rfb.js --bundle --format=esm --minify --target=es2022 \
    --legal-comments=inline --outfile=novnc.min.js \
    "--banner:js=/* noVNC 1.7.0, core/rfb.js and what it imports, minified. MPL-2.0 (parts BSD and MIT); source: \
https://github.com/novnc/noVNC/tree/v1.7.0 and @novnc/novnc 1.7.0 on npm; how this file is made: \
ui/web/novnc/README.md of OOS. */"
node -e "const z=require('zlib'),f=require('fs');f.writeFileSync('novnc.min.js.gz',z.gzipSync(f.readFileSync('novnc.min.js'),{level:9}))"
```

The module has a top-level `await` (noVNC asks the browser what it can decode), so the page loads it with
`<script type="module">`.
