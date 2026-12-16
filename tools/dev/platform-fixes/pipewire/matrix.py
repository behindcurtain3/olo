# SPDX-License-Identifier: MIT
"""Run one isolated module initialization per case. No service or socket."""
from pathlib import Path
import subprocess

prefix = "raop.ip=192.0.2.1 raop.port=7000 "
multiple = "should be an integer multiple"
small = "cannot be lower"
mismatch = "doesn't match"
logs = {v: Path(f"logs/raop-{v}.log").open("w") for v in ("original", "candidate")}
count = 0
HANG_GUARD = 30


def case(name, opts="", frames=352, *, rate=44100, user=None, override=None,
         payload=96, minimum=66150, reply="", extra=(), patched_only=False):
    global count
    control = reply == "rtp"
    raw = 1 if control else rate//4
    if override is not None:
        raw = override
    target = frames if control else max(frames, raw//frames*frames)
    expected = dict(rate=rate, payload=payload, frames=frames, target=target,
                    node=f"{target//2 if 'aes67.driver-group' in opts else target}/{rate}",
                    startup=target*10**9//rate if "process.latency.from.sess=true" in opts else 0)
    if not control:
        ad = 4096 if "transport=tcp" in opts else 352
        latency = max(minimum, int(reply or "0"))
        expected.update(advertised=ad, initial=f"{ad}/44100", sdp=ad, minimum=minimum,
                        sdp_min=11025 if "auth_setup" in opts else 0,
                        record=latency, process=latency+11025)
    if name == "float":
        expected["nearest"] = 8306
    prior = None
    for v, log in logs.items():
        if patched_only and v == "original":
            continue
        command = [f"build/{v}/latency", ("" if control else prefix)+opts, reply]
        result = subprocess.run(command, capture_output=True, text=True, check=True, timeout=HANG_GUARD)
        print(" ".join(filter(None,(name,opts,reply))), file=log)
        print(result.stderr+result.stdout, file=log, flush=True)
        values = dict(item.split("=") for item in result.stdout.split())
        assert all(values[k] == str(value) for k,value in expected.items()), (v,name,values,expected)
        implicit = user is None and not control
        warnings = list(extra)
        if not control and (v == "original" or not implicit):
            if raw < frames:
                warnings.append(small)
            elif raw % frames:
                warnings.append(multiple)
        assert len(result.stderr.splitlines()) == len(warnings) and all(
            w in result.stderr for w in warnings), (v,name,result.stderr,warnings)
        if not implicit:
            assert values["session"] == ("-" if control else user)
        elif v == "original":
            assert values["session"] == "250"
        else:
            assert int(values["parsed"]) == target, (name,values)
        if implicit:
            del values["session"], values["parsed"]
        if prior is not None:
            assert values == prior, (name,values,prior)
        prior = values
    count += 1
    print(f"{name}: {frames} frames, target {target}, node {expected['node']}, warnings after {len(warnings)}")

case("udp")
case("tcp", "raop.transport=tcp stream.props={ process.latency.from.sess=true }", reply="90000")
case("auth", "raop.encryption.type=auth_setup raop.latency.ms=1", minimum=11025, reply="500")
case("minimum", "raop.latency.ms=2000", minimum=88200, reply="66150")
case("udp-mtu", "net.mtu=1308", 317)
case("tcp-mtu", "raop.transport=tcp net.mtu=1308", 317)
case("nested-mtu", "net.mtu=1200 stream.props={ net.mtu=1448 net.header=48 }", 347)
case("invalid-mtu", "stream.props={ net.mtu=40 }", 310, extra=["invalid MTU"])
case("min", "net.mtu=128", 88)
case("max", "net.mtu=8000", 882)
case("custom-min", "sess.min-ptime=10", 441)
case("custom-max", "sess.max-ptime=5", 220)
case("framecount", "stream.props={ rtp.framecount=4096 }", 4096)
case("one-packet", "stream.props={ rtp.framecount=22050 }", 22050)
case("ptime", "stream.props={ rtp.ptime=4.1 }", 180)
case("both-disagree", "stream.props={ rtp.ptime=4.1 rtp.framecount=256 }", 180, extra=[mismatch])
case("top-ptime-ignored", "rtp.ptime=10 rtp.framecount=441")
case("float", "stream.props={ rtp.framecount=2769 process.latency.from.sess=true }", 2769)
case("audio", "sess.media=audio", payload=127)
case("nested-media", "sess.media=audio stream.props={ sess.media=raop }")
case("rate-stride", "audio.rate=48000 audio.format=S24BE", 234, rate=48000)
case("split", "stream.props={ aes67.driver-group=fixture process.latency.from.sess=true }")
case("explicit-default", "sess.latency.msec=250", user="250")
case("nested-default", "stream.props={ sess.latency.msec=250 }", user="250")
case("explicit-small", "sess.latency.msec=1", user="1", override=44)
case("explicit-odd", "sess.latency.msec=101", user="101", override=4454)
case("nested-wins", "sess.latency.msec=250 stream.props={ rtp.ptime=10 sess.latency.msec=20 }",
     441, user="20", override=882)
case("explicit-aligned", "sess.latency.msec=250 stream.props={ rtp.framecount=441 }", 441, user="250")
case("generic-raop", "sess.media=raop audio.rate=44100 net.mtu=1448", reply="rtp")
case("generic-audio", "audio.rate=48000 stream.name=test rtp.framecount=240", 240,
     rate=48000, payload=127, reply="rtp")
print(f"{count} comparisons passed")

# The original leaves psamples uninitialized for matching settings.
case("matching", "stream.props={ rtp.ptime=7.981859 rtp.framecount=352 }", patched_only=True)
case("matching-rounded", "stream.props={ rtp.ptime=7.98 rtp.framecount=352 }", patched_only=True)
case("matching-generic", "sess.media=audio audio.rate=48000 rtp.ptime=5 rtp.framecount=240",
     240, rate=48000, payload=127, reply="rtp", patched_only=True)
invalid = subprocess.run(["build/candidate/latency", "sess.media=audio audio.rate=48000 rtp.ptime=0.001", "rtp"],
                         timeout=HANG_GUARD, capture_output=True, text=True)
assert invalid.returncode == 1 and "must cover at least one sample" in invalid.stderr, invalid
print("Matching packet settings and sub-sample duration checks passed")
