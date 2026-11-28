"""Embed texts with Palace's own embedder (palace-bench embed), cached on disk."""
import hashlib
import json
import os
import subprocess

import numpy as np

EXE = os.path.abspath(os.environ.get("PALACE_BENCH", "data/out/r1128/bin/pb-x3.exe"))
DIR = os.environ.get("PALACE_LAB_CACHE", "data/out/r1128/labcache")
MODEL = "minilm-l6-v2-q8"
_mem = {}


def _key(text):
    return hashlib.blake2b(text.encode("utf-8"), digest_size=8).hexdigest()


def _load():
    if _mem or not os.path.isdir(DIR):
        return
    for name in os.listdir(DIR):
        if name.endswith(".keys.json"):
            keys = json.load(open(os.path.join(DIR, name)))
            vecs = np.fromfile(os.path.join(DIR, name.replace(".keys.json", ".f32")), dtype="<f4")
            vecs = vecs.reshape(len(keys), -1)
            for k, v in zip(keys, vecs):
                _mem[k] = v


def embed(texts):
    """-> array (len(texts), dim)."""
    _load()
    missing, seen = [], set()
    for t in texts:
        k = _key(t)
        if k not in _mem and k not in seen:
            seen.add(k)
            missing.append(t)
    if missing:
        os.makedirs(DIR, exist_ok=True)
        tag = _key("".join(_key(t) for t in missing))
        src = os.path.join(DIR, tag + ".in.jsonl")
        dst = os.path.join(DIR, tag + ".f32")
        with open(src, "w", encoding="utf-8", newline="\n") as f:
            for t in missing:
                f.write(json.dumps(t) + "\n")
        subprocess.run([EXE, "embed", src, dst, "--model", MODEL], check=True, capture_output=True)
        vecs = np.fromfile(dst, dtype="<f4").reshape(len(missing), -1)
        keys = [_key(t) for t in missing]
        json.dump(keys, open(os.path.join(DIR, tag + ".keys.json"), "w"))
        os.remove(src)
        for k, v in zip(keys, vecs):
            _mem[k] = v
    return np.stack([_mem[_key(t)] for t in texts])
