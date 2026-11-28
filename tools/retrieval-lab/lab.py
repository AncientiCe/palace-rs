"""Offline replay of Palace's hybrid ranker over a palace-bench research dump.

A run directory holds research_questions.jsonl, research_texts.jsonl and
<benchmark>_cases.jsonl (written with --research-dump --dump-chunks N); the
vector cache holds every drawer vector. `load` joins them; `baseline_scores`
re-computes ranker.rs so a variant can change one thing at a time.

No gold label is read anywhere but `metrics`.
"""
import json
import math
import os
import struct
import sys
from collections import Counter, defaultdict

import numpy as np

COS_W, BM_W = 0.65, 0.35
K1, B = 1.5, 0.75
SOURCE_WEIGHT, SOURCE_DECAY = 0.1, 0.9
RECENCY = 0.05


def load_vectors(path):
    data = open(path, "rb").read()
    out, at = {}, 0
    while at + 12 <= len(data):
        key, dim = struct.unpack_from("<QI", data, at)
        end = at + 12 + dim * 4
        if end > len(data):
            break
        out[key] = np.frombuffer(data, dtype="<f4", count=dim, offset=at + 12)
        at = end
    return out


_tok_cache = {}


def tokenize(text):
    out, cur = [], []
    for ch in text:
        if ch.isalnum():
            cur.append(ch)
        elif cur:
            out.append("".join(cur))
            cur = []
    if cur:
        out.append("".join(cur))
    res = []
    for t in out:
        t = t.lower()
        if len(t.encode("utf-8")) >= 2:
            res.append(t)
    return res


def tokens_of(key, text):
    got = _tok_cache.get(key)
    if got is None:
        toks = tokenize(text)
        got = (Counter(toks), len(toks))
        _tok_cache[key] = got
    return got


class Q:
    pass


def _rows(path):
    """JSON lines; a torn last line of a run still in progress is skipped."""
    with open(path, encoding="utf-8") as f:
        for line in f:
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                return


def load(run_dir, vcache_file, benchmark, limit=None):
    texts = {}
    for row in _rows(os.path.join(run_dir, "research_texts.jsonl")):
        texts[row["key"]] = row["text"]
    vectors = load_vectors(vcache_file)
    comps = {}
    for row in _rows(os.path.join(run_dir, f"{benchmark}_cases.jsonl")):
        comps[row["question_id"]] = row
    qs = []
    if True:
        for row in _rows(os.path.join(run_dir, "research_questions.jsonl")):
            if row["question_id"] not in comps:
                break
            q = Q()
            q.qid = row["question_id"]
            q.qtype = row["question_type"]
            q.question = row["question"]
            q.qdate = row["question_date"]
            q.conv = row.get("conversation_id")
            q.gold = set(row["answer_session_ids"])
            q.sess_ids = [s[0] for s in row["sessions"]]
            q.sess_dates = [s[1] for s in row["sessions"]]
            d, seen_ids = [], set()
            for x in row["drawers"]:
                # A haystack that lists a session twice stores its drawers once.
                ident = (row["sessions"][x[0]][0], x[1])
                if ident not in seen_ids:
                    seen_ids.add(ident)
                    d.append(x)
            q.d_sess = np.array([x[0] for x in d], dtype=np.int32)
            q.d_chunk = np.array([x[1] for x in d], dtype=np.int32)
            q.d_key = [x[2] for x in d]
            q.texts = [texts[k] for k in q.d_key]
            q.V = np.stack([vectors[int(k, 16)] for k in q.d_key]).astype(np.float32)
            q.qv = np.array(row["query_vector"], dtype=np.float32)
            case = comps[q.qid]
            q.case = case
            q.tokens = np.array([len(t.encode("utf-8")) // 4 for t in q.texts])
            q.gold_turns = []
            n = len(d)
            q.rust = {name: np.zeros(n) for name in (
                "combined", "cosine", "bm25", "coding_boost", "preference_match",
                "date_boost", "source_boost", "repeat_discount")}
            src = f"{san(benchmark)}__{san(q.conv or q.qid)}__"
            index = {}
            for i in range(n):
                index[f"{src}{san(q.sess_ids[q.d_sess[i]])}#{q.d_chunk[i]}"] = i
            q.rust_seen = np.zeros(n, dtype=bool)
            for ch in case.get("chunks", []):
                i = index.get(ch["drawer_id"])
                if i is None:
                    continue
                q.rust_seen[i] = True
                for name in q.rust:
                    q.rust[name][i] = ch.get(name, 0.0)
            qs.append(q)
            if limit and len(qs) >= limit:
                break
    return qs


def san(text):
    out, last = [], False
    for ch in text:
        if ch.isascii() and ch.isalnum():
            out.append(ch.lower())
            last = False
        elif not last:
            out.append("_")
            last = True
    return "".join(out).strip("_")


def cosine(q):
    V, v = q.V, q.qv
    num = V @ v
    den = np.linalg.norm(V, axis=1) * np.linalg.norm(v)
    return np.where(den > 0, num / np.maximum(den, 1e-30), 0.0).astype(np.float64)


def bm25(q, query=None, k1=K1, b=B, return_parts=False):
    """Palace's BM25 over this question's drawers."""
    stats = [tokens_of(k, t) for k, t in zip(q.d_key, q.texts)]
    n = len(stats)
    lens = np.array([s[1] for s in stats], dtype=np.float64)
    avg = lens.mean() if n else 0.0
    terms = set(tokenize(query if query is not None else q.question))
    scores = np.zeros(n)
    parts = {}
    if avg <= 0:
        return (scores, parts) if return_parts else scores
    for term in terms:
        tf = np.array([s[0].get(term, 0) for s in stats], dtype=np.float64)
        df = float((tf > 0).sum())
        if df == 0:
            continue
        idf = math.log((n - df + 0.5) / (df + 0.5) + 1.0)
        part = idf * (tf * (k1 + 1)) / (tf + k1 * (1 - b + b * lens / avg))
        part[tf == 0] = 0.0
        scores += part
        parts[term] = (idf, part)
    return (scores, parts) if return_parts else scores


def round3(x):
    return np.round(x * 1000.0) / 1000.0


def add_source_evidence(combined, sess, weight=SOURCE_WEIGHT):
    if weight <= 0:
        return combined.copy()
    best = defaultdict(float)
    second = defaultdict(float)
    for c, s in zip(combined, sess):
        if c > best[s]:
            second[s] = best[s]
            best[s] = c
        elif c > second[s]:
            second[s] = c
    out = combined.copy()
    for i, (c, s) in enumerate(zip(combined, sess)):
        sibling = second[s] if c >= best[s] else best[s]
        out[i] = c + weight * sibling
    return out


def spread_sources(combined, sess, decay=SOURCE_DECAY):
    order = np.argsort(-combined, kind="stable")
    if not (0.0 <= decay < 1.0):
        return combined.copy(), order
    out = combined.copy()
    seen = defaultdict(int)
    for i in order:
        s = sess[i]
        out[i] = combined[i] * (decay ** seen[s])
        seen[s] += 1
    return out, np.argsort(-out, kind="stable")


def baseline_parts(q):
    cos = np.maximum(round3(cosine(q)), 0.0)
    bm = bm25(q)
    return cos, bm


def fuse(q, cos, bm, extras=True, cos_w=COS_W, bm_w=BM_W):
    mx = bm.max() if len(bm) else 0.0
    nb = bm / mx if mx > 0 else np.zeros_like(bm)
    combined = cos * cos_w + nb * bm_w
    if extras:
        combined = combined + q.rust["coding_boost"] + q.rust["preference_match"] + q.rust["date_boost"]
    return np.maximum(combined + RECENCY, 0.0)


def finish(q, combined, source_weight=SOURCE_WEIGHT, decay=SOURCE_DECAY):
    """Source evidence, sort, spread: returns (final scores, drawer order)."""
    with_src = add_source_evidence(combined, q.d_sess, source_weight)
    return spread_sources(with_src, q.d_sess, decay)


def baseline(q):
    cos, bm = baseline_parts(q)
    return finish(q, fuse(q, cos, bm))


def session_order(q, order):
    seen, out = set(), []
    for i in order:
        s = int(q.d_sess[i])
        if s not in seen:
            seen.add(s)
            out.append(q.sess_ids[s])
    return out


def metrics(qs, ranker, ks=(1, 3, 5, 10), label="", per_type=False, quiet=False):
    """ranker(q) -> drawer order (best first). Session and drawer views."""
    agg = Counter()
    types = defaultdict(Counter)
    per_q = {}
    for q in qs:
        if not q.gold:
            continue
        res = ranker(q)
        order = res[1] if isinstance(res, tuple) else res
        sess = session_order(q, order)
        row = {}
        for k in ks:
            top = set(sess[:k])
            row[f"any@{k}"] = int(bool(top & q.gold))
            row[f"all@{k}"] = int(q.gold <= top)
            row[f"cov@{k}"] = len(top & q.gold) / len(q.gold)
            dtop = {q.sess_ids[int(q.d_sess[i])] for i in order[:k]}
            row[f"d_any@{k}"] = int(bool(dtop & q.gold))
            row[f"d_all@{k}"] = int(q.gold <= dtop)
        # rank of the last gold session (inf when one is missing)
        pos = {s: r for r, s in enumerate(sess)}
        row["mrr"] = max((1.0 / (pos[g] + 1) for g in q.gold if g in pos), default=0.0)
        for name, val in row.items():
            agg[name] += val
            types[q.qtype][name] += val
        agg["n"] += 1
        types[q.qtype]["n"] += 1
        per_q[q.qid] = row
    if not quiet:
        n = agg["n"]
        head = f"{label:28s} n={n} "
        head += " ".join(f"any@{k}={agg[f'any@{k}']:.0f}" for k in ks)
        head += " | " + " ".join(f"all@{k}={agg[f'all@{k}']:.0f}" for k in ks if k > 1)
        head += " | cov@5=%.4f cov@10=%.4f" % (agg["cov@5"] / n, agg["cov@10"] / n)
        head += " | d_any@5=%d d_all@5=%d d_all@10=%d mrr=%.4f" % (
            agg["d_any@5"], agg["d_all@5"], agg["d_all@10"], agg["mrr"] / n)
        print(head)
        if per_type:
            for t in sorted(types):
                c = types[t]
                print(f"    {t:28s} n={c['n']:3d} any@1={c['any@1']:.0f} any@5={c['any@5']:.0f} "
                      f"any@10={c['any@10']:.0f} all@5={c['all@5']:.0f} all@10={c['all@10']:.0f} "
                      f"d_all@5={c['d_all@5']:.0f}")
    return agg, per_q


def diff(base, new, name):
    """Wins and losses of `new` against `base` for one per-question metric."""
    wins = [q for q in base if new[q][name] > base[q][name]]
    losses = [q for q in base if new[q][name] < base[q][name]]
    return wins, losses


def verify(qs, n_show=5):
    """How closely the replica matches the Rust run."""
    bad_bm, bad_cos, bad_top = 0, 0, 0
    for q in qs:
        cos, bm = baseline_parts(q)
        seen = q.rust_seen
        if not np.allclose(bm[seen], q.rust["bm25"][seen], atol=1e-9):
            bad_bm += 1
        if not np.allclose(cos[seen], q.rust["cosine"][seen], atol=1.5e-3):
            bad_cos += 1
        _, order = baseline(q)
        if session_order(q, order)[:10] != q.case["ranked_session_ids"][:10]:
            bad_top += 1
            if n_show > 0:
                n_show -= 1
                print("  top10 differs:", q.qid)
    print(f"verify: {len(qs)} questions, bm25 mismatches {bad_bm}, cosine mismatches {bad_cos}, top-10 session lists differing {bad_top}")


# ---- evidence turns -------------------------------------------------------

def _words(text):
    return [w for w in "".join(ch.lower() if ch.isalnum() else " " for ch in text).split()]


def _grams(words, n=5):
    return {tuple(words[i:i + n]) for i in range(len(words) - n + 1)}


def attach_turns(qs, evidence):
    """evidence: question id -> [(session id, turn text)]. Sets q.gold_turns to
    one set of drawer indexes per gold turn: the drawers that hold it. A drawer
    holds a turn when it has half of the turn's word 5-grams (20 are enough;
    long replies are split over several drawers), or all its words in order
    for a turn shorter than five words."""
    for q in qs:
        turns = evidence.get(q.qid, [])
        by_sess = defaultdict(list)
        for i, s in enumerate(q.d_sess):
            by_sess[q.sess_ids[int(s)]].append(i)
        cache = {}
        q.gold_turns = []
        for sess, text in turns:
            words = _words(text)
            grams = _grams(words)
            holders = set()
            for i in by_sess.get(sess, []):
                if i not in cache:
                    dw = _words(q.texts[i])
                    cache[i] = (_grams(dw), " " + " ".join(dw) + " ")
                dg, dtext = cache[i]
                if grams:
                    need = min(math.ceil(len(grams) / 2), 20)
                    if len(grams & dg) >= need:
                        holders.add(i)
                elif words and (" " + " ".join(words) + " ") in dtext:
                    holders.add(i)
            q.gold_turns.append(holders)


def turn_metrics(qs, ranker, ks=(5, 10), budgets=(1000, 2000, 4000, 8000), label="", per_type=False):
    """Evidence-turn recall of the drawers a search returns: the first K, or
    as many as fit a token budget (four bytes a token)."""
    agg = Counter()
    types = defaultdict(Counter)
    per_q = {}
    for q in qs:
        if not q.gold_turns:
            continue
        res = ranker(q)
        order = res[1] if isinstance(res, tuple) else res
        cum = np.cumsum(q.tokens[order])
        cuts = {f"k{k}": k for k in ks}
        for b in budgets:
            cuts[f"t{b}"] = int(np.searchsorted(cum, b, side="right"))
        row = {}
        for name, cut in cuts.items():
            got = set(int(i) for i in order[:cut])
            found = [bool(h & got) for h in q.gold_turns]
            row[f"rec_{name}"] = sum(found) / len(found)
            row[f"all_{name}"] = int(all(found))
            row[f"any_{name}"] = int(any(found))
            row[f"tok_{name}"] = float(cum[cut - 1]) if cut > 0 else 0.0
        row["unreachable"] = sum(1 for h in q.gold_turns if not h) / len(q.gold_turns)
        for name, val in row.items():
            agg[name] += val
            types[q.qtype][name] += val
        agg["n"] += 1
        types[q.qtype]["n"] += 1
        per_q[q.qid] = row
    n = max(agg["n"], 1)
    names = [f"k{k}" for k in ks] + [f"t{b}" for b in budgets]
    print(f"{label:28s} n={agg['n']} (turn recall / all turns / any turn)  unreachable={agg['unreachable'] / n:.3f}")
    print("    " + "  ".join(
        f"{nm}: {agg['rec_' + nm] / n:.3f}/{agg['all_' + nm] / n:.3f}/{agg['any_' + nm] / n:.3f} ({agg['tok_' + nm] / n:.0f}t)"
        for nm in names))
    if per_type:
        for t in sorted(types):
            c = types[t]
            m = max(c["n"], 1)
            print(f"    {t:26s} n={c['n']:4d} " + "  ".join(
                f"{nm}: {c['rec_' + nm] / m:.2f}/{c['all_' + nm] / m:.2f}" for nm in names))
    return agg, per_q


def evidence_longmemeval(path):
    out = {}
    for item in json.load(open(path, encoding="utf-8")):
        turns = []
        for sid, sess in zip(item["haystack_session_ids"], item["haystack_sessions"]):
            for turn in sess:
                if turn.get("has_answer"):
                    turns.append((sid, turn["content"]))
        out[item["question_id"]] = turns
    return out


def evidence_beam(path):
    out = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            row = json.loads(line)
            out[row["question_id"]] = [(t["session_id"], t["content"]) for t in row.get("answer_turns", [])]
    return out


def evidence_locomo(raw_path, canonical_path):
    text = {}
    for sample in json.load(open(raw_path, encoding="utf-8")):
        conv = sample["conversation"]
        for key, val in conv.items():
            if isinstance(val, list):
                for turn in val:
                    body = turn.get("text", "")
                    if turn.get("blip_caption"):
                        body = f"{body} [shares a photo: {turn['blip_caption']}]"
                    text[(sample["sample_id"], turn["dia_id"])] = f"{turn['speaker']}: {body}"
    out = {}
    with open(canonical_path, encoding="utf-8") as f:
        for line in f:
            row = json.loads(line)
            out[row["question_id"]] = [
                ("S" + d[1:].split(":")[0], text[(row["conversation_id"], d)])
                for d in row["answer_turns"] if (row["conversation_id"], d) in text]
    return out


if __name__ == "__main__":
    run_dir, vcache, bench = sys.argv[1:4]
    qs = load(run_dir, vcache, bench)
    verify(qs)
    metrics(qs, baseline, label="replica baseline", per_type=True)
