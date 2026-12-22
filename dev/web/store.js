// What the browser client keeps between visits (7.4 W11): the lists, the last few threads and
// this browser's own small files (drafts, layouts). It is the person's messages and code, so it
// belongs to one pairing: the mark in localStorage names the home and the session it is for, and
// nothing is read or written unless they match. Removing the mark is synchronous and takes effect
// in every tab at once, so ending access never waits for the database.
const MARK = 'ochre-cache'; // ochre-host's pair.html removes it too
const DATABASE = 'ochre';
const RECORDS = 'records';
// A host forgets a session that was idle this long (ochre-engine's SESSION_IDLE_MS); a copy that
// old belongs to a session that has ended.
const IDLE_MS = 30 * 24 * 60 * 60 * 1000;

const same = (a, b) => Boolean(a && b) && a.home === b.home && a.session === b.session;

/** Whose copy this browser holds: `{home, session, at}`, or null. */
export function owner() {
    try {
        const mark = JSON.parse(localStorage.getItem(MARK));
        return mark && Date.now() - mark.at < IDLE_MS ? mark : null;
    } catch {
        return null;
    }
}

/** The host just accepted this session: what is kept from now on is its. */
export function claim(home, session) {
    try {
        localStorage.setItem(MARK, JSON.stringify({ home, session, at: Date.now() }));
    } catch { /* no storage: nothing is kept */ }
}

// One connection for the page's life, so a write made as the page goes away starts at once.
let database = null;
function open() {
    return new Promise((done, failed) => {
        const request = indexedDB.open(DATABASE, 1);
        request.onupgradeneeded = () => request.result.createObjectStore(RECORDS);
        request.onsuccess = () => {
            database = request.result;
            database.onclose = database.onversionchange = () => {
                database?.close();
                database = null;
            };
            done(database);
        };
        request.onerror = () => failed(request.error);
    });
}

/** Runs `work` on the records in one transaction; resolves when it is on disk. */
async function records(mode, work) {
    const transaction = (database ?? await open()).transaction(RECORDS, mode);
    return new Promise((done, failed) => {
        const result = work(transaction.objectStore(RECORDS));
        transaction.oncomplete = () => done(result);
        transaction.onerror = transaction.onabort = () => failed(transaction.error);
    });
}

/** Access has ended (or passed to another session): forget everything. */
export async function clear() {
    try {
        localStorage.removeItem(MARK);
    } catch { /* no storage */ }
    try {
        await records('readwrite', (store) => store.clear());
    } catch { /* no database, so nothing in it */ }
}

/** `who` no longer holds this browser: forgets everything, unless another session has it by now. */
export async function release(who) {
    const now = owner();
    if (!now || same(now, who)) await clear();
    else await drop(who);
}

/** The records kept for `who` as `[key, text]` pairs; another's are deleted, never returned. */
export async function load(who) {
    const kept = [];
    if (!same(who, owner())) return kept;
    try {
        await records('readwrite', (store) => {
            store.openCursor().onsuccess = (event) => {
                const cursor = event.target.result;
                if (!cursor) return;
                if (same(cursor.value, who)) kept.push([cursor.key, cursor.value.text]);
                else cursor.delete();
                cursor.continue();
            };
        });
    } catch {
        return [];
    }
    return kept;
}

/**
 * Writes `put` (`[key, text]` pairs) for `who`, and drops every record whose key starts with
 * `scope` and is not in `keep`. Does nothing once the browser is someone else's or signed out.
 */
export async function save(who, put, scope, keep) {
    if (!same(who, owner())) return;
    try {
        await records('readwrite', (store) => {
            store.getAllKeys().onsuccess = (event) => {
                for (const key of event.target.result) {
                    if (key.startsWith(scope) && !keep.includes(key)) store.delete(key);
                }
                for (const [key, text] of put) {
                    store.put({ home: who.home, session: who.session, text }, key);
                }
            };
        });
    } catch { /* full or refused: the copy is only a convenience */ }
    // Signed out, or paired anew, while this was being written.
    if (!same(who, owner())) await drop(who);
}

/** Deletes the records of `who` that were written after the browser passed on. */
async function drop(who) {
    try {
        await records('readwrite', (store) => {
            store.openCursor().onsuccess = (event) => {
                const cursor = event.target.result;
                if (!cursor) return;
                if (same(cursor.value, who)) cursor.delete();
                cursor.continue();
            };
        });
    } catch { /* as above */ }
}
