// Keeps things in the browser's database (IndexedDB), in stores that are all
// used in the same way: `all`, `put` and `delete`, each returning a promise.
// Everything kept has an `id`.

const NAME = "fishrod";
const VERSION = 1;

export async function openStores(names, factory = globalThis.indexedDB) {
  const database = await new Promise((resolve, reject) => {
    const request = factory.open(NAME, VERSION);
    request.onupgradeneeded = () => {
      for (const name of names) request.result.createObjectStore(name, { keyPath: "id" });
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  // Another window wants a newer version.
  database.onversionchange = () => database.close();
  const act = (name, mode, action) =>
    new Promise((resolve, reject) => {
      const transaction = database.transaction(name, mode);
      const request = action(transaction.objectStore(name));
      transaction.oncomplete = () => resolve(request.result);
      transaction.onabort = transaction.onerror = () => reject(transaction.error);
    });
  const store = (name) => ({
    all: () => act(name, "readonly", (store) => store.getAll()),
    put: (item) => act(name, "readwrite", (store) => store.put(item)),
    delete: (id) => act(name, "readwrite", (store) => store.delete(id)),
  });
  return Object.fromEntries(names.map((name) => [name, store(name)]));
}
