((variables, [method, url, rows, text, reason, json], response, faker, record, change) => {
    const {parse, stringify, rawJSON} = JSON;
    const readOnly = () => { throw new TypeError("Este campo é somente leitura."); };
    const fixed = {defineProperty: readOnly, setPrototypeOf: readOnly, preventExtensions: readOnly};
    const locked = {...fixed, set: readOnly, deleteProperty: readOnly};
    function expose(name, value) {
        Object.defineProperty(globalThis, name, {get: () => value, set: readOnly});
    }

    // Só o tipo do valor recusado: o próprio valor pode ser um segredo.
    function kindOf(value) {
        if (value === null) return "null";
        if (typeof value === "number" && !Number.isFinite(value)) return "um número não finito";
        return typeof value;
    }

    function protect(value) {
        if (value === null || typeof value !== "object") return value;
        for (const key of Object.keys(value)) value[key] = protect(value[key]);
        return new Proxy(value, locked);
    }

    const initial = Object.assign(Object.create(null), Object.fromEntries(variables));
    const values = Object.assign(Object.create(null), initial);
    expose("env", new Proxy(values, {
        ...fixed,
        set(target, key, value) {
            if (value == null || typeof value === "function" || typeof value === "symbol" ||
                (typeof value === "number" && !Number.isFinite(value)))
                throw new TypeError(`env.${String(key)} recebeu ${kindOf(value)}. O valor anterior foi mantido.`);
            const str = typeof value === "object" ? stringify(value) : String(value);
            if (str === undefined)
                throw new TypeError(`env.${String(key)} recebeu ${kindOf(value)}, que não vira texto. O valor anterior foi mantido.`);
            change(key, str, str === initial[key]);
            target[key] = str;
            return true;
        },
        deleteProperty(target, key) {
            if (key in target) change(key, undefined, !(key in initial));
            return delete target[key];
        }
    }));

    function headers(original, writable, replacement) {
        const data = Object.create(null);
        const names = new Map();
        const lower = key => typeof key === "string" ? key.toLowerCase() : key;
        const name = key => names.get(lower(key))?.[0] ?? key;
        for (const pair of original) {
            const [key, value] = pair;
            if (!names.has(lower(key))) {
                names.set(lower(key), pair);
                if (!replacement) data[key] = value;
            }
        }
        const proxy = new Proxy(data, {
            ...fixed,
            get: (_, key) => data[name(key)],
            has: (_, key) => name(key) in data,
            set: writable ? (_, key, value) => {
                if (value == null)
                    throw new TypeError("O valor do cabeçalho não pode ser null ou undefined.");
                const str = String(value);
                if (!names.has(lower(key))) names.set(lower(key), [key]);
                data[name(key)] = str;
                return true;
            } : readOnly,
            deleteProperty: writable ? (_, key) => delete data[name(key)] : readOnly
        });
        if (replacement) {
            for (const [key, value] of replacement) proxy[key] = value;
        }
        function result() {
            const output = [];
            for (const pair of original) {
                const first = names.get(lower(pair[0]));
                const current = data[first[0]];
                if (current === first[1]) output.push(pair);
                else if (pair === first && current !== undefined) output.push([first[0], current]);
            }
            for (const [key, initial] of names.values()) {
                if (initial === undefined && key in data) output.push([key, data[key]]);
            }
            return output;
        }
        return {proxy, result};
    }

    // Para o mesmo Number, trocar 1 por 1.0 ou 1e0 não perde algarismos.
    function significantDigits(literal) {
        const [mantissa] = literal.split(/[eE]/);
        return mantissa.replace(".", "").match(/[1-9](?:\d*[1-9])?/)?.[0];
    }

    // Marca só valores fora de strings. Uma chave sem aspas mantém o corpo como texto.
    function requestBody() {
        if (text === undefined) return {value: undefined};
        // Corpo de texto nunca vira objeto, mesmo que o conteúdo seja JSON.
        if (!json) return {value: text};
        const tokens = [];
        const marked = text.replace(/"(?:[^"\\]|\\.)*"|\{\{[^{}]+\}\}(?!\s*:)/g, part => {
            if (part.startsWith("{{")) return '"\\u007b' + (tokens.push(part) - 1) + '"';
            return part.startsWith('"\\u007b') ? '"{' + part.slice(7) : part;
        });
        const references = new Set(tokens);
        const originals = new WeakMap();
        const byValue = new Map();
        const negativeZero = Symbol();
        const valueKey = item => Object.is(item, -0) ? negativeZero : item;
        let value;
        try {
            value = parse(marked, function(key, item, {source}) {
                const token = source?.startsWith('"\\u007b');
                if (token) item = tokens[Number(item.slice(1))];
                const number = typeof item === "number";
                if (token) byValue.set(item, source);
                if (number) {
                    const printed = String(item);
                    if (printed !== source && significantDigits(printed) !== significantDigits(source))
                        byValue.set(valueKey(item), source);
                }
                if (number || references.has(item) || originals.has(item)) {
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
            const positions = new WeakMap();
            return stringify(body, function(key, item) {
                const old = positions.get(this)?.get(key);
                if (item !== null && typeof item === "object") {
                    // Limite: um objeto copiado e movido na mesma operação, como em
                    // `slice(1).map(x => ({...x}))`, não tem identidade nem posição original, e o
                    // mapa da posição pode ser o de outro item. Se os itens misturam `{{id}}` com
                    // e sem aspas, ou inteiros grandes que arredondam para o mesmo número, a cópia
                    // pode levar o literal do outro. Para manter o literal, edite o objeto no
                    // lugar em vez de copiá-lo e movê-lo.
                    positions.set(item, originals.get(item) ?? originals.get(item === body ? value : old?.item));
                    return item;
                }
                // Fora da posição original, valores iguais são indistinguíveis. Prevalece a
                // referência sem aspas ou o último literal que arredondou para esse número.
                const source = old && Object.is(old.item, item)
                    ? old.source : byValue.get(valueKey(item));
                return source === undefined ? item : rawJSON(source);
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
            if (value !== fields.proxy) fields = headers(rows, true, Object.entries(value));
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
            if (body?.serialize && typeof value !== "string") body.value = value;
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
    expose("req", req);
    if (!before) {
        const [status, pairs, text, tempo] = response;
        let value;
        expose("res", new Proxy({
            status, headers: headers(pairs, false).proxy, text, tempo,
            get body() {
                if (value !== undefined) return value;
                try {
                    value = protect(parse(text));
                } catch (error) {
                    if (!(error instanceof SyntaxError)) throw error;
                    value = text;
                }
                return value;
            }
        }, locked));
    }
    expose("teste", (name, condition) => record(String(name), !!condition));
    expose("faker", faker);
    expose("console", {
        log(...args) {
            record(args.map(x => typeof x === "object" && !(x instanceof Error)
                ? stringify(x) : String(x)).join(" "), undefined);
        }
    });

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
