"use strict";

run(async () => {
    node("h1", "Offline notebook");
    const read = (db, name, key) => result(db.transaction(name).objectStore(name).get(key));
    await check("offline-cache", async () => {
        const cache = await caches.open("guide");
        const response = await fetch("/read", {headers: {"X-Edition": "spring"}});
        await cache.put("/read", response);
        equal(await (await cache.match("/read")).json(), {edition: "spring", number: 1});
        equal((await api("/read")).number, 2);
    });
    await check("offline-version", async () => {
        const cache = await caches.open("guide");
        await cache.put("/read", new Response("Autumn guide"));
        equal((await cache.keys()).length, 1);
        equal(await (await caches.match("/read")).text(), "Autumn guide");
    });
    let db;
    await check("offline-list", async () => {
        db = await openStore("notebook", 1, database => {
            const notes = database.createObjectStore("notes", {keyPath: "id"});
            notes.createIndex("place", "place");
            database.createObjectStore("outbox", {keyPath: "id"});
        });
        await write(db, "notes", {id: 1, place: "Ridge"}, {id: 2, place: "Hill"}, {id: 3, place: "Creek"});
        const sorted = await result(db.transaction("notes").objectStore("notes").index("place").getAll());
        equal(sorted.map(note => note.id), [3, 2, 1]);
        const list = node("section", "");
        sorted.forEach(note => node("p", note.place, list));
    });
    await check("offline-abort", async () => {
        const tx = db.transaction("notes", "readwrite");
        const store = tx.objectStore("notes");
        const aborted = new Promise(resolve => { tx.onabort = resolve; });
        store.delete(2);
        store.put({id: 3, place: "Dome"});
        tx.abort();
        await aborted;
        equal([(await read(db, "notes", 2)).place, (await read(db, "notes", 3)).place], ["Hill", "Creek"]);
    });
    await check("offline-upgrade", async () => {
        db.close();
        db = await openStore("notebook", 2, (database, tx) => tx.objectStore("notes").createIndex("lookup", ["place", "id"]));
        const lookup = db.transaction("notes").objectStore("notes").index("lookup");
        equal((await result(lookup.get(["Ridge", 1]))).place, "Ridge");
    });
    await check("offline-storage", async () => {
        const child = await frame("/blank");
        const updated = nextEvent(window, "storage");
        child.contentWindow.localStorage.setItem("units", "cm");
        const change = await updated;
        equal([change.key, change.newValue, localStorage.units], ["units", "cm", "cm"]);
        node("p", "Record changes in " + change.newValue);
    });
    await check("offline-session", async () => {
        const child = await frame("/blank");
        child.contentWindow.sessionStorage.setItem("selected", "Creek");
        const loaded = nextEvent(child, "load");
        child.contentWindow.location.reload();
        await loaded;
        equal(child.contentWindow.sessionStorage.selected, "Creek");
    });
    await check("offline-draft", async () => {
        const note = {id: 8, text: "Clouds clearing."};
        const reply = await fetch("/unavailable", {method: "POST", body: JSON.stringify(note)});
        if (reply.status === 503) await write(db, "outbox", note);
        equal(await read(db, "outbox", 8), note);
    });
    await check("offline-sync", async () => {
        for (let attempt = 0; attempt < 2; attempt++) {
            const entry = await read(db, "outbox", 8);
            if (!entry) continue;
            await api("/note", entry);
            const tx = db.transaction("outbox", "readwrite");
            tx.objectStore("outbox").delete(entry.id);
            await nextEvent(tx, "complete");
        }
        equal(await api("/note"), [{id: 8, text: "Clouds clearing."}]);
    });
    await check("offline-clear", async () => {
        db.close();
        await nextEvent(indexedDB.deleteDatabase("notebook"), "success");
        let created = false;
        const empty = await openStore("notebook", 1, () => { created = true; });
        equal([created, empty.objectStoreNames.length, localStorage.units], [true, 0, "cm"]);
        empty.close();
    });
});
