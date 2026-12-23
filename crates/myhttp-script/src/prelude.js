((variables, [method, url, rows, text, reason], response, faker, record, change) => {
    const {parse, stringify, rawJSON} = JSON;
    const readOnly = () => { throw new TypeError("Este campo é somente leitura."); };
    const fixed = {defineProperty: readOnly, setPrototypeOf: readOnly, preventExtensions: readOnly};
    const locked = {...fixed, set: readOnly, deleteProperty: readOnly};

    function protect(value) {
        if (value === null || typeof value !== "object") return value;
        for (const key of Object.keys(value)) value[key] = protect(value[key]);
        return new Proxy(value, locked);
    }

    const initial = Object.assign(Object.create(null), Object.fromEntries(variables));
    const values = Object.assign(Object.create(null), initial);
    globalThis.env = new Proxy(values, {
        ...fixed,
        set(target, key, value) {
            if (value == null || typeof value === "function" || typeof value === "symbol" ||
                (typeof value === "number" && !Number.isFinite(value)))
                throw new TypeError("Valor inválido para a variável de ambiente.");
            const str = typeof value === "object" ? stringify(value) : String(value);
            if (str === undefined)
                throw new TypeError("Não é permitido gravar esse valor no ambiente.");
            change(key, str, str === initial[key]);
            target[key] = str;
            return true;
        },
        deleteProperty(target, key) {
            if (key in target) change(key, undefined, !(key in initial));
            return delete target[key];
        }
    });

    function headers(original, writable) {
        const data = Object.create(null);
        const names = new Map();
        const touched = new Set();
        const lower = key => typeof key === "string" ? key.toLowerCase() : key;
        const name = key => names.get(lower(key)) ?? key;
        for (const [key, value] of original) {
            if (!names.has(lower(key))) {
                names.set(lower(key), key);
                data[key] = value;
            }
        }
        const proxy = new Proxy(data, {
            ...fixed,
            get: (_, key) => data[name(key)],
            has: (_, key) => name(key) in data,
            set: writable ? (_, key, value) => {
                const str = String(value);
                touched.add(lower(key));
                names.set(lower(key), name(key));
                data[name(key)] = str;
                return true;
            } : readOnly,
            deleteProperty: writable ? (_, key) => {
                touched.add(lower(key));
                return delete data[name(key)];
            } : readOnly
        });
        function result() {
            const output = [];
            for (const pair of original) {
                const key = lower(pair[0]);
                if (!touched.has(key)) output.push(pair);
                else if (names.has(key)) {
                    if (name(key) in data) output.push([name(key), data[name(key)]]);
                    names.delete(key);
                }
            }
            for (const key of touched) {
                if (names.has(key) && name(key) in data) output.push([name(key), data[name(key)]]);
            }
            return output;
        }
        return {proxy, result};
    }

    // Marca só referências fora de strings. O escape de "{" nunca sai do stringify comum.
    function requestBody() {
        if (text === undefined) return {value: undefined};
        const tokens = [];
        const marked = text.replace(/"(?:[^"\\]|\\.)*"|\{\{[^{}]+\}\}/g, part => {
            if (part.startsWith("{{")) return '"\\u007b' + (tokens.push(part) - 1) + '"';
            return part.startsWith('"\\u007b') ? '"{' + part.slice(7) : part;
        });
        const originals = new WeakMap();
        let value;
        try {
            value = parse(marked, function(key, item, {source}) {
                const token = source?.startsWith('"\\u007b');
                if (token) item = tokens[Number(item.slice(1))];
                if (token || (typeof item === "number" && String(item) !== source)) {
                    if (!originals.has(this)) originals.set(this, new Map());
                    originals.get(this).set(key, {item, source});
                }
                return item;
            });
        } catch (error) {
            if (error instanceof SyntaxError) return {value: text};
            throw error;
        }
        function serialize(body) {
            return stringify(body, function(key, item) {
                const old = originals.get(this === body ? value : this)?.get(key);
                return old && Object.is(old.item, item) ? rawJSON(old.source) : item;
            })?.replace(/"\\u007b(\d+)"/g, (_, i) => tokens[i]);
        }
        return {value, serialize, initial: serialize(value)};
    }

    const before = response === undefined;
    let fields = headers(rows, before);
    let body;
    const request = {
        method, url,
        get headers() { return fields.proxy; },
        set headers(value) {
            if (!before) readOnly();
            if (value !== fields.proxy) fields = headers(Object.entries(value), true);
        },
        get body() {
            if (reason !== undefined) throw new TypeError("Corpo indisponível em " + reason + ".");
            if (!body) {
                body = requestBody();
                if (!before) body.value = protect(body.value);
            }
            return body.value;
        },
        set body(value) {
            if (!before) readOnly();
            if (reason !== undefined) throw new TypeError("Corpo indisponível em " + reason + ".");
            if (body && Object.is(value, body.value)) return;
            if (body?.serialize && value !== null && typeof value === "object") body.value = value;
            else body = {value};
        }
    };
    const req = new Proxy(request, before ? {
        ...fixed,
        deleteProperty: readOnly,
        set(target, key, value) {
            if (!Object.hasOwn(target, key)) readOnly();
            target[key] = key === "method" || key === "url" ? String(value) : value;
            return true;
        }
    } : locked);
    Object.defineProperty(globalThis, "req", {get: () => req, set: readOnly});
    if (!before) {
        const [status, pairs, text, tempo] = response;
        let value;
        try {
            value = parse(text);
        } catch (error) {
            if (!(error instanceof SyntaxError)) throw error;
            value = text;
        }
        const res = new Proxy({
            status, headers: headers(pairs, false).proxy, text, tempo, body: protect(value)
        }, locked);
        Object.defineProperty(globalThis, "res", {get: () => res, set: readOnly});
    }
    globalThis.teste = (name, condition) => record(String(name), !!condition);
    globalThis.faker = faker;
    globalThis.console = {
        log(...args) {
            record(args.map(x => typeof x === "object" ? stringify(x) : String(x)).join(" "), undefined);
        }
    };

    return () => {
        let result = text;
        if (body?.serialize) {
            const current = body.serialize(body.value);
            if (current !== body.initial) result = current;
        } else if (body) {
            result = typeof body.value === "string" ? body.value : stringify(body.value);
        }
        return [request.method, request.url, fields.result(), result];
    };
})
