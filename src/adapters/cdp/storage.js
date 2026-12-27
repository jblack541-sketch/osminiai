(async (saved, expected) => {
    const origin = location.origin;
    if ((expected !== null && expected !== origin) || (saved && saved.origin !== origin))
        throw Error("Storage origin mismatch for " + origin);
    if (saved && saved.version !== 1) throw Error("Unsupported storage version");

    const tag = "$osminiai";
    let placeholders = 0;
    function encode(v, seen = new Set()) {
        if (v === null || ["string", "boolean"].includes(typeof v) || Number.isFinite(v)) return v;
        if (v instanceof Date && Number.isFinite(+v)) return {[tag]: "Date", value: +v};
        if (ArrayBuffer.isView(v) || v instanceof ArrayBuffer) {
            const bytes = v instanceof ArrayBuffer ? new Uint8Array(v) :
                new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
            return {[tag]: "binary", type: v.constructor.name, value: Array.from(bytes)};
        }
        if (v && !seen.has(v) && (Array.isArray(v) || Object.getPrototypeOf(v) === Object.prototype)) {
            seen.add(v);
            const result = Array.isArray(v) ? v.map(x => encode(x, seen)) :
                Object.fromEntries(Object.entries(v).map(([k,x]) => [k,encode(x,seen)]));
            seen.delete(v);
            return Object.hasOwn(result, tag) ? {[tag]: "escaped", value: result} : result;
        }
        placeholders++;
        return {[tag]: "unsupported"};
    }
    const views = [DataView, Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
        Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, globalThis.Float16Array];
    function decode(v) {
        if (!v || typeof v !== "object") return v;
        if (Array.isArray(v)) return v.map(decode);
        if (v[tag] === "Date") return new Date(v.value);
        if (v[tag] === "unsupported") return null;
        if (v[tag] === "binary") {
            const buffer = Uint8Array.from(v.value).buffer;
            if (v.type === "ArrayBuffer") return buffer;
            const View = views.find(c => c && c.name === v.type);
            return new View(buffer);
        }
        return Object.fromEntries(Object.entries(v[tag] === "escaped" ? v.value : v)
            .map(([k,x]) => [k,decode(x)]));
    }
    function open(info, version) {
        return new Promise((resolve,reject) => {
            const req = indexedDB.open(info.name, version);
            req.onerror = () => reject(req.error);
            req.onsuccess = () => resolve(req.result);
            req.onupgradeneeded = () => {
                for (const store of info.stores || []) {
                    if (req.result.objectStoreNames.contains(store.name)) continue;
                    const target = req.result.createObjectStore(store.name, store);
                    for (const i of store.indexes) target.createIndex(i.name, i.keyPath, i);
                }
            };
        });
    }
    function transfer(db, store) {
        return new Promise((resolve,reject) => {
            const tx = db.transaction(store.name, saved ? "readwrite" : "readonly");
            tx.onabort = () => reject(tx.error || Error("Storage transaction aborted"));
            tx.oncomplete = resolve;
            const table = tx.objectStore(store.name);
            if (saved) {
                try {
                    table.clear();
                    for (const r of store.records) {
                        if (table.keyPath === null) table.put(decode(r.value),decode(r.key));
                        else table.put(decode(r.value));
                    }
                } catch (e) { tx.abort(); reject(e); }
            } else {
                store.keyPath = table.keyPath;
                store.autoIncrement = table.autoIncrement;
                store.indexes = Array.from(table.indexNames, name => {
                    const {keyPath, unique, multiEntry} = table.index(name);
                    return {name,keyPath,unique,multiEntry};
                });
                store.records = [];
                table.openCursor().onsuccess = e => {
                    const cursor = e.target.result;
                    if (!cursor) return;
                    let value;
                    try { value = encode(cursor.value); }
                    catch { placeholders++; value = {[tag]: "unsupported"}; }
                    store.records.push({key: encode(cursor.key), value});
                    cursor.continue();
                };
            }
        });
    }
    if (saved) {
        for (const [storage,values] of [[localStorage,saved.localStorage],[sessionStorage,saved.sessionStorage]]) {
            Storage.prototype.clear.call(storage);
            for (const [key,value] of Object.entries(values)) Storage.prototype.setItem.call(storage,key,value);
        }
    }
    const state = saved || {version:1, origin, localStorage:{...localStorage},
        sessionStorage:{...sessionStorage}, indexedDB:await indexedDB.databases()};
    let records = 0;
    for (const info of state.indexedDB) {
        let db;
        try {
            try { db = await open(info, info.version); }
            catch (e) {
                if (!saved || e.name !== "VersionError") throw e;
                db = await open(info);
            }
            if (!saved) info.stores = Array.from(db.objectStoreNames, name => ({name}));
            if (saved && info.stores.some(s => !db.objectStoreNames.contains(s.name))) {
                db.close();
                db = await open(info, db.version + 1);
            }
            for (const store of info.stores) {
                await transfer(db,store);
                records += store.records.length;
            }
        } finally { db?.close(); }
    }
    const summary = {localStorage:Object.keys(state.localStorage).length,
        sessionStorage:Object.keys(state.sessionStorage).length, indexedDB:state.indexedDB.length,
        records, placeholders};
    return saved ? {summary} : {summary,state};
})
