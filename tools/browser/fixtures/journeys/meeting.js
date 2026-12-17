"use strict";

async function renderTone() {
    const context = new OfflineAudioContext(1, 16000, 16000);
    const oscillator = context.createOscillator();
    const mix = context.createGain();
    oscillator.frequency.value = 500;
    mix.gain.value = 0.25;
    mix.gain.setValueAtTime(0, 0.5);
    oscillator.connect(mix).connect(context.destination);
    oscillator.start();
    return context.startRendering();
}

function present(color) {
    const canvas = node("canvas", "");
    canvas.width = 160;
    canvas.height = 120;
    const ctx = canvas.getContext("2d");
    const stream = canvas.captureStream(24);
    const [track] = stream.getVideoTracks();
    let phase = 0;
    function draw() {
        if (track.readyState === "ended") return;
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 160, 120);
        ctx.fillStyle = "white";
        ctx.fillRect(phase++ % 148, 8, 12, 12);
        requestAnimationFrame(draw);
    }
    draw();
    return track;
}

async function connect(a, b) {
    const waiting = new Map([[a, []], [b, []]]);
    let problem;
    const failed = new Promise((_, reject) => { problem = reject; });
    for (const [source, dest] of [[a, b], [b, a]]) {
        source.onicecandidate = ({candidate}) => {
            if (!candidate) return;
            if (waiting.has(dest)) waiting.get(dest).push(candidate);
            else dest.addIceCandidate(candidate).catch(problem);
        };
    }
    async function apply(source, dest, description) {
        await source.setLocalDescription(description);
        await dest.setRemoteDescription(description);
        const pending = waiting.get(dest);
        waiting.delete(dest);
        for (const candidate of pending) await dest.addIceCandidate(candidate);
    }
    const opened = nextEvent(b, "datachannel");
    const channel = a.createDataChannel("Slides");
    const ready = nextEvent(channel, "open");
    const setup = async () => {
        await apply(a, b, await a.createOffer());
        await apply(b, a, await b.createAnswer());
        const receiving = (await opened).channel;
        await ready;
        return [channel, receiving];
    };
    return Promise.race([setup(), failed]);
}

function nextFrame(video) {
    return new Promise((resolve, reject) => {
        const callback = video.requestVideoFrameCallback((_, frame) => {
            clearTimeout(timer);
            resolve(frame.presentedFrames);
        });
        const timer = setTimeout(() => {
            video.cancelVideoFrameCallback(callback);
            reject(new Error("No new video frame after " + video.getVideoPlaybackQuality().totalVideoFrames));
        }, 8000);
    });
}

async function checkPicture(video, expected) {
    const ctx = document.createElement("canvas").getContext("2d");
    const pixel = () => {
        ctx.drawImage(video, 0, 0, 160, 120);
        return Array.from(ctx.getImageData(80, 60, 1, 1).data).slice(0, 3);
    };
    await video.play();
    let actual;
    for (let i = 0; i < 120; ++i) {
        const snapshot = await nextFrame(video);
        actual = pixel();
        if (actual.every((value, index) => Math.abs(value - expected[index]) <= 20)) {
            // Taking one snapshot must leave the call playing, even if the
            // canvas never draws a second frame.
            const first = await nextFrame(video);
            const second = await nextFrame(video);
            assert(snapshot < first && first < second, "Video stopped advancing after a snapshot");
            return;
        }
    }
    throw new Error("Received " + actual + " instead of " + expected);
}

run(async () => {
    node("h1", "Morning briefing");
    let a, b, channel, remote, sender, incoming, first, second;
    const video = node("video", "");
    video.muted = true;
    video.playsInline = true;
    video.width = 160;
    video.height = 120;
    try {
        await check("call-audio", async () => {
            const track = (await renderTone()).getChannelData(0);
            const audible = track.subarray(0, 8000);
            const energy = audible.reduce((acc, v) => acc + v * v, 0);
            assert(energy > 245 && energy < 255, "Wrong tone energy " + energy);
            assert(track.subarray(8100).every(v => Math.abs(v) < 0.00001), "Mute did not silence the tone");
        });
        await check("call-level", async () => {
            const samples = (await renderTone()).getChannelData(0);
            const level = samples.reduce((peak, v) => Math.max(peak, Math.abs(v)), 0);
            const meter = node("meter", "");
            meter.value = level;
            assert(Math.abs(meter.value - 0.25) < 0.001, "Unexpected peak " + level);
        });
        await check("call-track", async () => {
            first = present("#2040e0");
            await paint();
            equal([first.kind, first.readyState], ["video", "live"]);
        });
        await check("call-channel", async () => {
            a = new RTCPeerConnection({iceServers: []});
            b = new RTCPeerConnection({iceServers: []});
            if (first) {
                incoming = nextEvent(b, "track");
                sender = a.addTrack(first);
            }
            [channel, remote] = await connect(a, b);
            const note = nextEvent(remote, "message");
            channel.send("Show the west ridge");
            equal((await note).data, "Show the west ridge");
            const answer = nextEvent(channel, "message");
            remote.send("Ready");
            equal((await answer).data, "Ready");
        });
        await check("call-binary", async () => {
            const chart = document.createElement("canvas");
            chart.width = chart.height = 32;
            chart.getContext("2d").fillRect(0, 0, 16, 16);
            const png = await new Promise(resolve => chart.toBlob(resolve, "image/png"));
            const bytes = await png.arrayBuffer();
            remote.binaryType = "arraybuffer";
            const message = nextEvent(remote, "message");
            channel.send(bytes);
            const received = new Uint8Array((await message).data);
            assert(received.length > 16 && received[0] === 137);
            equal(received, new Uint8Array(bytes));
        });
        await check("call-video", async () => {
            assert(channel && incoming, "No video connection");
            video.srcObject = new MediaStream([(await incoming).track]);
            await checkPicture(video, [32, 64, 224]);
        });
        await check("call-replace", async () => {
            assert(sender && video.srcObject, "No presentation to replace");
            second = present("#e04020");
            await sender.replaceTrack(second);
            await checkPicture(video, [224, 64, 32]);
            assert(a.getSenders().length === 1 && sender.track === second);
        });
        await check("call-stats", async () => {
            const stats = await b.getStats();
            const videoIn = Array.from(stats.values()).find(s => s.type === "inbound-rtp" && s.kind === "video");
            if (!(videoIn?.bytesReceived > 0 && videoIn.framesDecoded > 0)) {
                throw new Error("Missing incoming video counters " + JSON.stringify({
                    connection: b.connectionState, bytes: videoIn?.bytesReceived, decoded: videoIn?.framesDecoded,
                    stream: video.srcObject?.active, ready: video.readyState, paused: video.paused, width: video.videoWidth,
                    error: video.error?.message
                }));
            }
        });
        await check("call-stop", async () => {
            first.stop();
            second?.stop();
            equal(first.readyState, "ended");
            if (second) equal(second.readyState, "ended");
        });
        await check("call-leave", async () => {
            channel.close();
            a.close();
            b.close();
            equal([a.connectionState, b.connectionState], ["closed", "closed"]);
        });
    } finally {
        first?.stop();
        second?.stop();
        video.srcObject = null;
        a?.close();
        b?.close();
    }
});
