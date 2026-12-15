"""Persistent binary stdin/stdout RVC worker for Atomic Voice.

Protocol (little-endian 16-byte header + payload):
  header = <IIII : (magic=0x52564331, cmd, payload_len, aux)
  cmd=1 AUDIO  : in = f32[N] @ 48kHz, out = f32[N] @ 48kHz, aux = infer_us
  cmd=2 LOAD   : in = UTF-8 "model_path\\nindex_path", out = empty, aux = 0(ok)/1(err)
  cmd=3 PARAMS : in = 5 x f32 (pitch_st, index_rate, chunk_ms, protect, reserved)
  cmd=4 QUIT   : exits cleanly
"""

from __future__ import annotations

import os
import struct
import sys
import time
from pathlib import Path

import numpy as np
from scipy.signal import resample_poly

from rvc_infer import RvcConverter

MAGIC = 0x52564331
CMD_AUDIO = 1
CMD_LOAD = 2
CMD_PARAMS = 3
CMD_QUIT = 4
HDR_STRUCT = struct.Struct("<IIII")
PARAMS_STRUCT = struct.Struct("<5f")

SR_APP = 48000
SR_16K = 16000


def log(msg: str) -> None:
    sys.stderr.write(msg + "\n")
    sys.stderr.flush()


def read_exact(stream, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = stream.read(n - len(buf))
        if not chunk:
            raise EOFError("stdin closed")
        buf.extend(chunk)
    return bytes(buf)


def write_packet(stream, cmd: int, payload: bytes, aux: int = 0) -> None:
    stream.write(HDR_STRUCT.pack(MAGIC, cmd, len(payload), aux))
    if payload:
        stream.write(payload)
    stream.flush()


def resample_audio(x: np.ndarray, src_sr: int, dst_sr: int) -> np.ndarray:
    if src_sr == dst_sr or len(x) == 0:
        return x.astype(np.float32, copy=False)
    g = int(np.gcd(src_sr, dst_sr))
    up = dst_sr // g
    down = src_sr // g
    return resample_poly(x, up, down).astype(np.float32, copy=False)


def main() -> int:
    models_dir = str(Path(__file__).resolve().parent / "models")
    try:
        converter = RvcConverter(models_dir)
    except Exception as exc:
        log(f"[RVC] ERR init failed: {exc}")
        return 1

    log(f"[RVC] INIT {converter.device_label()}")

    stdin = sys.stdin.buffer
    stdout = sys.stdout.buffer

    pitch_st = 0.0
    index_rate = 0.5
    chunk_ms = 140.0
    protect = 0.33

    # Sliding 48 kHz input history (0.75 s) + output crossfade buffer
    hist_len = int(0.75 * SR_APP)
    in_hist = np.zeros(hist_len, dtype=np.float32)
    pending_in = np.zeros(0, dtype=np.float32)
    out_queue = np.zeros(0, dtype=np.float32)
    prev_tail = np.zeros(0, dtype=np.float32)
    xfade_len = 480  # 10 ms Hann crossfade at 48 kHz

    while True:
        try:
            hdr = read_exact(stdin, HDR_STRUCT.size)
        except EOFError:
            break
        magic, cmd, plen, _aux = HDR_STRUCT.unpack(hdr)
        if magic != MAGIC:
            log(f"[RVC] ERR bad magic {magic:#x}")
            break
        payload = read_exact(stdin, plen) if plen > 0 else b""

        if cmd == CMD_QUIT:
            write_packet(stdout, CMD_QUIT, b"", 0)
            break

        if cmd == CMD_PARAMS:
            if len(payload) >= PARAMS_STRUCT.size:
                pitch_st, index_rate, chunk_ms, protect, _ = PARAMS_STRUCT.unpack(payload[: PARAMS_STRUCT.size])
                chunk_ms = float(np.clip(chunk_ms, 80.0, 240.0))
            continue

        if cmd == CMD_LOAD:
            text = payload.decode("utf-8", errors="replace")
            parts = text.split("\n", 1)
            model_path = parts[0].strip()
            index_path = parts[1].strip() if len(parts) > 1 else ""
            try:
                dev = converter.load_model(model_path, index_path)
                # Warm up once on silence so CUDA kernels compile before live speech
                warm = np.zeros(int(0.25 * SR_16K), dtype=np.float32)
                _, _ = converter.convert_16k(warm, pitch_st, index_rate, protect)
                in_hist.fill(0.0)
                pending_in = np.zeros(0, dtype=np.float32)
                out_queue = np.zeros(0, dtype=np.float32)
                prev_tail = np.zeros(0, dtype=np.float32)
                log(f"[RVC] READY {dev} {Path(model_path).stem}")
                write_packet(stdout, CMD_LOAD, b"", 0)
            except Exception as exc:
                log(f"[RVC] ERR {exc}")
                write_packet(stdout, CMD_LOAD, str(exc).encode("utf-8"), 1)
            continue

        if cmd == CMD_AUDIO:
            samples = np.frombuffer(payload, dtype=np.float32)
            n_in = len(samples)
            if converter.net_g is None and converter.onnx_sess is None:
                write_packet(stdout, CMD_AUDIO, samples.tobytes(), 0)
                continue

            pending_in = np.concatenate((pending_in, samples))
            block_len = int(round(chunk_ms * SR_APP / 1000.0))
            block_len = max(1920, (block_len // 480) * 480)
            infer_us = 0

            while len(pending_in) >= block_len:
                blk = pending_in[:block_len]
                pending_in = pending_in[block_len:]

                # Shift sliding context window
                if block_len >= hist_len:
                    in_hist[:] = blk[-hist_len:]
                else:
                    in_hist[:-block_len] = in_hist[block_len:]
                    in_hist[-block_len:] = blk

                t0 = time.perf_counter()
                ctx_16k = resample_audio(in_hist, SR_APP, SR_16K)
                conv_sr, tgt_sr = converter.convert_16k(
                    ctx_16k,
                    pitch_st=pitch_st,
                    index_rate=index_rate,
                    protect=protect,
                )
                conv_48k = resample_audio(conv_sr, tgt_sr, SR_APP)
                infer_us = int((time.perf_counter() - t0) * 1_000_000)

                take_len = block_len + xfade_len
                if len(conv_48k) >= take_len:
                    seg = conv_48k[-take_len:].copy()
                else:
                    seg = np.pad(conv_48k, (max(0, take_len - len(conv_48k)), 0))[-take_len:].copy()

                if len(prev_tail) == xfade_len:
                    fade_in = np.linspace(0.0, 1.0, xfade_len, dtype=np.float32)
                    seg[:xfade_len] = prev_tail * (1.0 - fade_in) + seg[:xfade_len] * fade_in

                out_chunk = seg[:block_len]
                prev_tail = seg[block_len : block_len + xfade_len].copy()
                out_queue = np.concatenate((out_queue, out_chunk))

            if len(out_queue) >= n_in:
                reply = out_queue[:n_in]
                out_queue = out_queue[n_in:]
            else:
                # Still priming first chunk: pass dry through smoothly
                reply = samples

            write_packet(stdout, CMD_AUDIO, np.asarray(reply, dtype=np.float32).tobytes(), infer_us)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
