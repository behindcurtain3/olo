"use strict";

const page = document.querySelector("main");
const statusLine = document.querySelector("output");
const station = document.querySelector("meta[name=station]").content;
const $ = selector => document.querySelector(selector);
const node = (tag, body, parent = page) => {
    const item = document.createElement(tag);
    item.textContent = body;
    parent.append(item);
    return item;
};

function assert(condition, message) {
    if (!condition) throw new Error(message || "Unexpected result");
}

function equal(actual, expected) {
    const received = JSON.stringify(actual);
    const wanted = JSON.stringify(expected);
    if (received !== wanted)
        throw new Error("Expected " + wanted + ", received " + received);
}

function nextEvent(target, name) {
    return new Promise((resolve, reject) => {
        const controller = new AbortController();
        const signal = controller.signal;
        target.addEventListener(name, event => { controller.abort(); resolve(event); }, { signal });
        target.addEventListener("error", event => {
            controller.abort();
            reject(target.error || event.error || new Error(name + " failed"));
        }, { signal });
    });
}

function paint() {
    return new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
}

async function api(path, data) {
    const response = await fetch(path, data === undefined ? {} : {
        method: "POST", body: JSON.stringify(data), headers: { "Content-Type": "application/json" }
    });
    if (!response.ok) throw new Error(path + " returned " + response.status);
    return response.json();
}

async function check(id, action) {
    statusLine.textContent = id;
    let timer, error = "";
    try {
        const guard = new Promise((resolve, reject) => {
            timer = setTimeout(() => reject(new Error("No result for " + id)), 30000);
        });
        await Promise.race([action(), guard]);
    } catch (reason) {
        error = String(reason).slice(0, 240);
    } finally {
        clearTimeout(timer);
    }
    await api("/result", { id, error });
}

async function input(target, action, expected, listener = target) {
    if (!document.hasFocus()) await nextEvent(window, "focus");
    target.focus();
    await paint();
    if (!document.hasFocus() || !target.matches(":focus")) throw new Error("Lost keyboard focus before " + action);
    const done = new Promise(resolve => {
        const listen = event => {
            if (!event.isTrusted || !expected()) return;
            listener.removeEventListener("input", listen);
            resolve();
        };
        listener.addEventListener("input", listen);
    });
    await api("/input", { action });
    await done;
}

async function frame(url, name) {
    const child = document.createElement("iframe");
    if (name) child.name = name;
    child.src = url;
    const loaded = nextEvent(child, "load");
    page.append(child);
    await loaded;
    return child;
}

async function openStore(name, version, change) {
    const request = indexedDB.open(name, version);
    request.onupgradeneeded = () => change(request.result, request.transaction);
    await nextEvent(request, "success");
    return request.result;
}

async function write(db, collection, ...items) {
    const tx = db.transaction(collection, "readwrite");
    const done = nextEvent(tx, "complete");
    for (const item of items) tx.objectStore(collection).put(item);
    await done;
}

async function result(request) {
    await nextEvent(request, "success");
    return request.result;
}

async function run(tests) {
    try {
        const restart = await tests();
        if (restart) {
            location.reload();
            return;
        }
        statusLine.textContent = "End of field log";
        await paint();
        await api("/done", {});
    } catch (error) {
        await api("/done", { error: String(error) });
    }
}
