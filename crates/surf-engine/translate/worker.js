// In the hidden page's worker, after bergamot-translator.js.
const ALIGN = { model: 256, lex: 64, vocab: 64 };
let engine = null, service = null;
const models = new Map();

const start = wasmBinary => new Promise((resolve, reject) => {
  const module = loadBergamot({
    INITIAL_MEMORY: 41943040,
    print: () => {},
    printErr: () => {},
    onAbort: () => reject(new Error('the translator stopped')),
    onRuntimeInitialized: () => Promise.resolve().then(() => resolve(module)),
    wasmBinary,
  });
});

const load = ({ from, to, alphas, files }) => {
  const memory = (kind, buffer) => {
    const m = new engine.AlignedMemory(buffer.byteLength, ALIGN[kind]);
    m.getByteArrayView().set(new Uint8Array(buffer));
    return m;
  };
  const vocabs = new engine.AlignedMemoryList();
  for (const v of files.vocabs) vocabs.push_back(memory('vocab', v));
  const config = {
    'beam-size': 1, normalize: '1.0', 'word-penalty': 0, 'max-length-break': 128, 'mini-batch-words': 1024,
    workspace: 128, 'max-length-factor': '2.0', 'skip-cost': true, 'cpu-threads': 0, quiet: true,
    'quiet-translation': true, 'gemm-precision': alphas ? 'int8shiftAlphaAll' : 'int8shiftAll', alignment: 'soft',
  };
  const text = '\n' + Object.entries(config).map(([k, v]) => `            ${k}: ${v}\n`).join('') + '            ';
  return new engine.TranslationModel(from, to, text, memory('model', files.model), memory('lex', files.lex), vocabs, null);
};

const translate = (names, texts) => {
  const messages = new engine.VectorString(), options = new engine.VectorResponseOptions();
  let responses = null;
  try {
    for (const t of texts) {
      messages.push_back(t);
      options.push_back({ qualityScores: false, alignment: true, html: true });
    }
    const [a, b] = names.map(n => models.get(n));
    responses = b ? service.translateViaPivoting(a, b, messages, options) : service.translate(a, messages, options);
    return texts.map((_, i) => responses.get(i).getTranslatedText());
  } finally {
    messages.delete();
    options.delete();
    if (responses) responses.delete();
  }
};

onmessage = async ({ data }) => {
  try {
    if (data.wasm) {
      engine = await start(data.wasm);
      service = new engine.BlockingService({ cacheSize: 0 });
      postMessage({ ready: true });
    } else if (data.load) {
      models.set(data.load.name, load(data.load));
    } else {
      postMessage({ job: data.job, texts: translate(data.models, data.texts) });
    }
  } catch (e) {
    postMessage({ job: data.job, error: String(e && e.message || e) });
  }
};
