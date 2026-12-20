`bergamot-translator.js` and `bergamot-translator.wasm.zst` are Mozilla's
translation engine as Firefox ships it (MPL-2.0,
https://github.com/mozilla/translations, v0.6.0): the script from
`toolkit/components/translations/bergamot-translator/` of Firefox's source,
the program from its `translations-wasm-v2` collection, version 4.0
(sha256 of the packed file 327fcfc7…6255). They belong together: update both.

`worker.js` runs it, `page.js` is what a translated page gets.
