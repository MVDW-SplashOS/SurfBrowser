// The hidden page: fetches the engine and the models, which only this page
// gets (translate.rs), and passes jobs to the worker.
(function (report, base) {
  const tell = data => report(JSON.stringify(data));
  const get = async (name, how) => (await fetch(base + name))[how]();
  let worker = null, chain = Promise.resolve();
  const loaded = new Map();
  chain = chain.then(async () => {
    const code = await Promise.all(['bergamot-translator.js', 'worker.js'].map(n => get(n, 'text')));
    worker = new Worker(URL.createObjectURL(new Blob(code, { type: 'text/javascript' })));
    worker.onerror = e => tell({ error: e.message || 'the translator does not start' });
    worker.onmessage = ({ data }) => { if (data.job !== undefined || data.error) tell(data); };
    const wasm = await get('bergamot-translator.wasm', 'arrayBuffer');
    worker.postMessage({ wasm }, [wasm]);
  }).catch(e => tell({ error: String(e) }));
  const need = model => {
    if (!loaded.has(model.name)) loaded.set(model.name, (async () => {
      const [m, lex, ...vocabs] = await Promise.all([model.model, model.lex, ...model.vocabs].map(f => get(f, 'arrayBuffer')));
      const load = { name: model.name, from: model.from, to: model.to, alphas: model.alphas, files: { model: m, lex, vocabs } };
      worker.postMessage({ load }, [m, lex, ...vocabs]);
    })());
    return loaded.get(model.name);
  };
  window.surfTranslate = ({ job, models, texts }) => {
    chain = chain.then(async () => {
      for (const m of models) await need(m);
      worker.postMessage({ job, models: models.map(m => m.name), texts });
    }).catch(e => tell({ job, error: String(e) }));
  };
  tell({ ready: true });
})
