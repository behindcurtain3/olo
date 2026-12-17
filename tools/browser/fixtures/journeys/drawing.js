"use strict";

run(async () => {
    node("h1", "Weather charts");
    const chart = () => {
        const canvas = node("canvas", "");
        canvas.width = 240;
        canvas.height = 120;
        return canvas;
    };
    const plot = chart();
    const ctx = plot.getContext("2d");
    const pixel = (context, x, y) => Array.from(context.getImageData(x, y, 1, 1).data);
    await check("draw-canvas", async () => {
        ctx.fillStyle = "#184978";
        ctx.fillRect(10, 70, 40, 50);
        ctx.fillStyle = "#18786e";
        ctx.fillRect(61, 41, 40, 79);
        ctx.fillText("Rainfall", 110, 30);
        equal([pixel(ctx, 15, 75), pixel(ctx, 73, 50), pixel(ctx, 0, 0)],
              [[24, 73, 120, 255], [24, 120, 110, 255], [0, 0, 0, 0]]);
    });
    await check("draw-png", async () => {
        const file = await new Promise(resolve => plot.toBlob(resolve, "image/png"));
        equal(file.type, "image/png");
        const image = new Image();
        image.src = URL.createObjectURL(file);
        await image.decode();
        URL.revokeObjectURL(image.src);
        const copy = chart().getContext("2d");
        copy.drawImage(image, 0, 0);
        equal(pixel(copy, 73, 50), [24, 120, 110, 255]);
    });
    await check("draw-svg", async () => {
        const map = node("section", "");
        map.innerHTML = '<svg width="240" height="120" viewBox="0 0 120 60">' +
            '<path d="M0 49L38 22L50 34L89 3L120 58" fill="#bcdfcc"/>' +
            '<circle cx="38" cy="22" r="3" fill="#153c54"/></svg>';
        const place = map.querySelector("circle").getBoundingClientRect();
        const view = map.firstChild.getBoundingClientRect();
        equal([Math.round(place.x - view.x), Math.round(place.y - view.y)], [70, 38]);
    });
    await check("draw-clip", async () => {
        const cropped = chart().getContext("2d");
        cropped.rect(0, 0, 56, 120);
        cropped.clip();
        cropped.drawImage(plot, 0, 0);
        equal([pixel(cropped, 15, 75), pixel(cropped, 73, 50)], [[24, 73, 120, 255], [0, 0, 0, 0]]);
    });
    await check("draw-blend", async () => {
        const overlay = chart().getContext("2d");
        overlay.fillStyle = "#ff0000";
        overlay.fillRect(0, 0, 90, 90);
        overlay.globalAlpha = 0.5;
        overlay.fillStyle = "#0000ff";
        overlay.fillRect(40, 40, 90, 70);
        const [r, g, b, a] = pixel(overlay, 75, 75);
        assert(Math.abs(r - 127.5) <= 1 && Math.abs(b - 127.5) <= 1 && g === 0 && a === 255);
    });
    let gl;
    function read(x, y) {
        const result = new Uint8Array(4);
        gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, result);
        return Array.from(result);
    }
    await check("draw-webgl", async () => {
        gl = chart().getContext("webgl");
        assert(gl, "WebGL unavailable");
        gl.clearColor(1, 0, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        equal(read(9, 12), [255, 0, 0, 255]);
    });
    await check("draw-scissor", async () => {
        assert(gl, "WebGL unavailable");
        gl.clearColor(1, 0, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.enable(gl.SCISSOR_TEST);
        gl.scissor(30, 30, 40, 40);
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        equal([read(31, 31), read(12, 12)], [[0, 255, 0, 255], [255, 0, 0, 255]]);
    });
    await check("draw-grid", async () => {
        const grid = node("div", "");
        grid.style = "display:grid; grid-template-columns:repeat(auto-fit,minmax(200px,1fr));width:480px";
        grid.append(plot, chart());
        equal(grid.firstChild.offsetTop, grid.lastChild.offsetTop);
        grid.style.width = "250px";
        assert(grid.firstChild.offsetTop < grid.lastChild.offsetTop, "The charts overlapped");
    });
    await check("draw-sticky", async () => {
        const readings = node("div", "");
        readings.style = "height:100px;overflow:auto";
        const heading = node("h3", "Temperature", readings);
        heading.style = "position:sticky;top:0";
        for (let i = 0; i < 20; i++) node("p", i + " °C", readings);
        const origin = heading.getBoundingClientRect().top;
        readings.scrollTop = 120;
        await paint();
        equal([readings.scrollTop, heading.getBoundingClientRect().top], [120, origin]);
    });
    await check("draw-animation", async () => {
        const marker = node("span", "Today");
        marker.style.display = "inline-block";
        const left = marker.getBoundingClientRect().left;
        const cursor = marker.animate({transform: ["translateX(0px)", "translateX(100px)"]}, 1000);
        cursor.pause();
        cursor.currentTime = 500;
        await cursor.ready;
        equal(Math.round(marker.getBoundingClientRect().left - left), 50);
    });
});
