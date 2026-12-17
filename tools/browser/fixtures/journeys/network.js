"use strict";

run(async () => {
    node("h1", "Weather service");
    await check("net-headers", async () => {
        const article = await fetch("/read", {headers: {"X-Edition": "Field"}});
        equal((await article.json()).edition, "Field");
    });
    await check("net-zip", async () => {
        const report = await fetch("/zipped");
        equal(node("p", await report.text()).textContent, "Mañana");
    });
    await check("net-range", async () => {
        const parts = [];
        for (const range of ["3-8", "9-13"]) {
            const response = await fetch("/range", {headers: {Range: "bytes=" + range}});
            equal([response.status, response.headers.get("Content-Range")], [206, "bytes " + range + "/16"]);
            parts.push(await response.text());
        }
        equal(parts.join(""), "3456789abcd");
    });
    await check("net-upload", async () => {
        const fields = new FormData();
        fields.append("site", "AB");
        fields.append("data", new Blob([new Uint8Array([0, 255, 81])]), "rain.dat");
        const receipt = await fetch("/form", {method: "POST", body: fields});
        equal(await receipt.json(), [["site", null, [65, 66]], ["data", "rain.dat", [0, 255, 81]]]);
    });
    await check("net-xhr", async () => {
        const request = new XMLHttpRequest();
        request.open("POST", "/note");
        request.responseType = "json";
        const finished = nextEvent(request, "load");
        request.send(JSON.stringify({text: "Two showers this evening."}));
        await finished;
        equal(request.response, [{text: "Two showers this evening."}]);
    });
    await check("net-cancel", async () => {
        const controller = new AbortController();
        const stream = await fetch("/hold", {signal: controller.signal});
        const reader = stream.body.getReader();
        equal(Array.from((await reader.read()).value), [76]);
        const pending = reader.read();
        controller.abort();
        const error = await pending.then(() => "", reason => reason.name);
        equal(error, "AbortError");
        equal((await api("/read")).number, 2);
    });
    await check("net-charset", async () => {
        const view = await frame("/catalog");
        equal(view.contentDocument.title, "Crème brûlée");
    });
    await check("net-cors", async () => {
        const report = await fetch(station + "/station");
        equal([report.headers.get("X-Station"), await report.json()], ["Signal Hill", "Southeast"]);
    });
    await check("net-worker", async () => {
        const measurements = Float32Array.of(16, 17.5, 19);
        const worker = new Worker("/mean.js");
        try {
            const average = nextEvent(worker, "message");
            worker.postMessage(measurements, [measurements.buffer]);
            equal([measurements.byteLength, (await average).data], [0, 17.5]);
        } finally {
            worker.terminate();
        }
    });
    await check("net-module", async () => {
        const {total} = await import("/sums/total.js");
        equal(node("p", "Rainfall " + total + " mm").textContent, "Rainfall 60 mm");
    });
});
