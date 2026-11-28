"""Single-change ranking variants over lab.Q objects. Each returns
(scores, drawer order). None reads gold labels."""
import math
import numpy as np
import lab


def parts(q):
    if not hasattr(q, "_parts"):
        q._cos_raw = lab.cosine(q)
        q._parts = (np.maximum(lab.round3(q._cos_raw), 0.0), lab.bm25(q))
    return q._parts


def base(q):
    cos, bm = parts(q)
    return lab.finish(q, lab.fuse(q, cos, bm))


def no_intent(q):
    """No coding-agent phrase boosts and no preference-match bonus."""
    cos, bm = parts(q)
    c = lab.fuse(q, cos, bm, extras=False) + q.rust["date_boost"]
    return lab.finish(q, c)


def no_extras(q):
    cos, bm = parts(q)
    return lab.finish(q, lab.fuse(q, cos, bm, extras=False))


def cos_only(q):
    cos, bm = parts(q)
    return lab.finish(q, cos.copy(), source_weight=0.0)


def bm_only(q):
    cos, bm = parts(q)
    return lab.finish(q, bm / max(bm.max(), 1e-9), source_weight=0.0)


def exact_cos(q):
    cos, bm = parts(q)
    return lab.finish(q, lab.fuse(q, np.maximum(q._cos_raw, 0.0), bm))


def _extras(q):
    return q.rust["coding_boost"] + q.rust["preference_match"] + q.rust["date_boost"] + lab.RECENCY


def bm_bound(q):
    """BM25 as a share of the best score the query could reach: every query
    term present at saturation, sum of idf * (k1 + 1)."""
    cos, _ = parts(q)
    bm, pt = lab.bm25(q, return_parts=True)
    bound = sum(idf * (lab.K1 + 1) for idf, _ in pt.values())
    nb = bm / bound if bound > 0 else bm
    return lab.finish(q, np.maximum(cos * lab.COS_W + nb * lab.BM_W + _extras(q), 0))


def rrf(q, k=60):
    cos, bm = parts(q)
    rc = np.empty(len(cos)); rc[np.argsort(-q._cos_raw, kind="stable")] = np.arange(len(cos))
    rb = np.empty(len(bm)); rb[np.argsort(-bm, kind="stable")] = np.arange(len(bm))
    s = 1.0 / (k + 1 + rc) + np.where(bm > 0, 1.0 / (k + 1 + rb), 0.0)
    return lab.finish(q, s, source_weight=0.0)


def no_source(q):
    cos, bm = parts(q)
    return lab.finish(q, lab.fuse(q, cos, bm), source_weight=0.0, decay=1.0)


def no_decay(q):
    cos, bm = parts(q)
    return lab.finish(q, lab.fuse(q, cos, bm), decay=1.0)


def run(qs, variants, turn=True, ks=(1, 5, 10), budgets=(1000, 2000, 4000)):
    out = {}
    for name, fn in variants:
        a, pq = lab.metrics(qs, fn, label=name)
        tq = None
        if turn and any(q.gold_turns for q in qs):
            _, tq = lab.turn_metrics(qs, fn, ks=ks, budgets=budgets, label="")
        out[name] = (pq, tq)
    return out


def wl(out, basename, name, metric, turn=False):
    b = out[basename][1 if turn else 0]; n = out[name][1 if turn else 0]
    w = sum(1 for k in b if n[k][metric] > b[k][metric]); l = sum(1 for k in b if n[k][metric] < b[k][metric])
    return f"+{w}/-{l}"


# ---- lexical analyzers ----------------------------------------------------
from collections import Counter, defaultdict
import porter

_an_cache = {}


def _analyzed(q, name, fn):
    out = []
    for k, t in zip(q.d_key, q.texts):
        got = _an_cache.get((name, k))
        if got is None:
            toks = fn(lab.tokenize(t))
            got = (Counter(toks), len(toks))
            _an_cache[(name, k)] = got
        out.append(got)
    return out


def bm25x(q, name, fn, query=None, k1=lab.K1, b=lab.B):
    stats = _analyzed(q, name, fn)
    n = len(stats)
    lens = np.array([s[1] for s in stats], dtype=np.float64)
    avg = lens.mean()
    scores = np.zeros(n)
    for term in set(fn(lab.tokenize(query if query is not None else q.question))):
        tf = np.array([s[0].get(term, 0) for s in stats], dtype=np.float64)
        df = float((tf > 0).sum())
        if df == 0:
            continue
        idf = math.log((n - df + 0.5) / (df + 0.5) + 1.0)
        part = idf * (tf * (k1 + 1)) / (tf + k1 * (1 - b + b * lens / max(avg, 1e-9)))
        scores += part
    return scores


def s_stem(tokens):
    """Harman's S-stemmer: plural endings only."""
    out = []
    for w in tokens:
        if len(w) > 3 and w.isascii():
            if w.endswith("ies") and not w.endswith(("eies", "aies")):
                w = w[:-3] + "y"
            elif w.endswith("es") and not w.endswith(("aes", "ees", "oes")):
                w = w[:-1]
            elif w.endswith("s") and not w.endswith(("us", "ss")):
                w = w[:-1]
        out.append(w)
    return out


def porter_stem(tokens):
    return [porter.stem(w) for w in tokens]


def with_bm(name, fn):
    def ranker(q):
        cos, _ = parts(q)
        return lab.finish(q, lab.fuse(q, cos, bm25x(q, name, fn)))
    return ranker


def both_forms(tokens):
    """Index the word and its Porter stem (stem only when it differs)."""
    out = []
    for w in tokens:
        out.append(w)
        s = porter.stem(w)
        if s != w:
            out.append(s)
    return out


# ---- spreading ------------------------------------------------------------

def spread_by(q, combined, weight_of, decay=lab.SOURCE_DECAY, top=60):
    """Greedy: each pick lowers what the rest keep by decay ** weight_of(i, j)
    for the picked j; only the first `top` picks are spread."""
    score = combined.copy()
    n = len(score)
    left = np.ones(n, dtype=bool)
    order = []
    for _ in range(min(top, n)):
        i = int(np.argmax(np.where(left, score, -1.0)))
        order.append(i)
        left[i] = False
        w = weight_of(i)
        score = np.where(left, score * decay ** w, score)
    rest = np.argsort(-np.where(left, score, -1.0), kind="stable")
    order += [int(i) for i in rest if left[i]]
    return score, np.array(order)


def _exchange_ids(q):
    if not hasattr(q, "_exch"):
        q._exch = np.array([hash((int(s), t.split("\n", 1)[0])) for s, t in zip(q.d_sess, q.texts)])
    return q._exch


def _unit(q):
    if not hasattr(q, "_unit"):
        nrm = np.linalg.norm(q.V, axis=1, keepdims=True)
        q._unit = q.V / np.maximum(nrm, 1e-9)
    return q._unit


def greedy_source(q):
    """Control: today's same-source decay, done greedily."""
    cos, bm = parts(q)
    c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
    return spread_by(q, c, lambda i: (q.d_sess == q.d_sess[i]).astype(float))


def exchange_decay(q):
    """Only parts of one exchange (same user turn) compete."""
    cos, bm = parts(q)
    c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
    ex = _exchange_ids(q)
    return spread_by(q, c, lambda i: (ex == ex[i]).astype(float))


def sim_decay(q, same_source_only=True, power=1.0):
    """Drawers lose score by how much they repeat a picked one: decay to the
    power of their cosine to it."""
    cos, bm = parts(q)
    c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
    U = _unit(q)

    def w(i):
        sim = np.maximum(U @ U[i], 0.0) ** power
        if same_source_only:
            sim = np.where(q.d_sess == q.d_sess[i], sim, 0.0)
        return sim
    return spread_by(q, c, w)


def sim_decay_all(q):
    return sim_decay(q, same_source_only=False)


# ---- sub-vectors ----------------------------------------------------------
import emb


def _split_exchange(text):
    head, _, rest = text.partition("\n")
    head = head[2:] if head.startswith("> ") else head
    return [p for p in (head.strip(), rest.strip()) if len(p) >= 20]


def prepare_subvectors(qs, splitter=_split_exchange, name="_sub"):
    """Embed the parts of every drawer once; per question keep (owner, unit vectors)."""
    uniq = {}
    for q in qs:
        for k, t in zip(q.d_key, q.texts):
            if k not in uniq:
                uniq[k] = splitter(t)
    flat = sorted({p for parts_ in uniq.values() for p in parts_})
    vecs = emb.embed(flat) if flat else np.zeros((0, 384), dtype=np.float32)
    at = {p: i for i, p in enumerate(flat)}
    nrm = vecs / np.maximum(np.linalg.norm(vecs, axis=1, keepdims=True), 1e-9)
    for q in qs:
        owner, rows = [], []
        for i, k in enumerate(q.d_key):
            for p in uniq[k]:
                owner.append(i)
                rows.append(at[p])
        setattr(q, name, (np.array(owner, dtype=np.int64), nrm[rows] if rows else np.zeros((0, 384))))
    return len(flat)


def _sub_best(q, name="_sub"):
    owner, U = getattr(q, name)
    best = np.zeros(len(q.texts))
    if len(owner):
        sims = U @ (q.qv / max(np.linalg.norm(q.qv), 1e-9))
        np.maximum.at(best, owner, sims)
    return best


def sub_max(q, name="_sub"):
    """A drawer's cosine is its best vector: whole text or one of its parts."""
    cos, bm = parts(q)
    c = np.maximum(cos, lab.round3(_sub_best(q, name)))
    return lab.finish(q, lab.fuse(q, c, bm))


def sub_mean(q, name="_sub"):
    """Mean of the whole-text cosine and the best part's."""
    cos, bm = parts(q)
    best = _sub_best(q, name)
    c = np.where(best > 0, (cos + np.maximum(best, 0)) / 2, cos)
    return lab.finish(q, lab.fuse(q, c, bm))


def neighbour_decay(q):
    """Compete only with what a hit already brings along: the other parts of
    its exchange and the chunks right before and after it."""
    cos, bm = parts(q)
    c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
    ex = _exchange_ids(q)

    def w(i):
        near = (q.d_sess == q.d_sess[i]) & (np.abs(q.d_chunk - q.d_chunk[i]) <= 1)
        return ((ex == ex[i]) | near).astype(float)
    return spread_by(q, c, w)


def compose(bm_fn=None, cos_fn=None, spread="source"):
    """Mix one lexical, one dense and one spreading choice."""
    def ranker(q):
        cos, bm = parts(q)
        if bm_fn:
            bm = bm25x(q, *bm_fn)
        if cos_fn:
            cos = cos_fn(q, cos)
        c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
        if spread == "source":
            return lab.spread_sources(c, q.d_sess)
        ex = _exchange_ids(q)
        if spread == "exchange":
            return spread_by(q, c, lambda i: (ex == ex[i]).astype(float))
        if spread == "sim":
            U = _unit(q)
            return spread_by(q, c, lambda i: np.where(q.d_sess == q.d_sess[i], np.maximum(U @ U[i], 0.0), 0.0))
        raise ValueError(spread)
    return ranker


def neighbour_evidence(combined, q, weight=lab.SOURCE_WEIGHT, reach=1):
    """Lift a drawer by `weight` times its best neighbour within `reach`
    chunks of the same source."""
    out = combined.copy()
    order = np.lexsort((q.d_chunk, q.d_sess))
    s, c, v = q.d_sess[order], q.d_chunk[order], combined[order]
    n = len(order)
    best = np.zeros(n)
    for step in range(1, reach + 1):
        for sign in (-1, 1):
            j = np.arange(n) + sign * step
            ok = (j >= 0) & (j < n)
            jj = np.clip(j, 0, n - 1)
            ok &= (s[jj] == s) & (np.abs(c[jj] - c) <= reach)
            best = np.maximum(best, np.where(ok, v[jj], 0.0))
    out[order] = v + weight * best
    return out


def full(bm_fn=None, evidence="source", spread="source", extras=True):
    def ranker(q):
        cos, bm = parts(q)
        if bm_fn:
            bm = bm25x(q, *bm_fn)
        c = lab.fuse(q, cos, bm, extras=extras)
        if not extras:
            c = c + q.rust["date_boost"]
        if evidence == "source":
            c = lab.add_source_evidence(c, q.d_sess)
        elif evidence == "neighbour":
            c = neighbour_evidence(c, q)
        elif evidence == "both":
            c = neighbour_evidence(lab.add_source_evidence(c, q.d_sess), q)
        if spread == "source":
            return lab.spread_sources(c, q.d_sess)
        if spread == "none":
            return c, np.argsort(-c, kind="stable")
        ex = _exchange_ids(q)
        if spread == "exchange":
            return spread_by(q, c, lambda i: (ex == ex[i]).astype(float))
        if spread == "neighbour":
            def w(i):
                near = (q.d_sess == q.d_sess[i]) & (np.abs(q.d_chunk - q.d_chunk[i]) <= 1)
                return ((ex == ex[i]) | near).astype(float)
            return spread_by(q, c, w)
        raise ValueError(spread)
    return ranker


DATASETS = {
    "locomo": ("x/locomo", "vcache_x", "beam", lambda: lab.evidence_locomo("data/locomo/locomo10.json", "data/locomo/locomo10_canonical.jsonl"), (1000, 2000, 4000)),
    "beam100K": ("x/beam_100K", "vcache_x", "beam", lambda: lab.evidence_beam("data/beam/canonical/beam_100K_turns.jsonl"), (2000, 4000, 8000)),
    "beam500K": ("x/beam_500K", "vcache_x", "beam", lambda: lab.evidence_beam("data/beam/canonical/beam_500K.jsonl"), (2000, 4000, 8000)),
    "beam1M": ("x/beam_1M", "vcache_x", "beam", lambda: lab.evidence_beam("data/beam/canonical/beam_1M.jsonl"), (2000, 4000, 8000)),
    "lme_s": ("base/lme_s", "vcache", "longmemeval", lambda: lab.evidence_longmemeval("data/longmemeval/longmemeval_s_cleaned.json"), (1000, 2000, 4000)),
    "lme_m": ("base/lme_m", "vcache", "longmemeval", lambda: lab.evidence_longmemeval("data/longmemeval/longmemeval_m_cleaned.json"), (1000, 2000, 4000)),
}


def dataset(name, root="data/out/r1128/"):
    run_dir, vc, bench, ev, budgets = DATASETS[name]
    qs = lab.load(root + run_dir + "/minilm-l6-v2-q8-exchange", root + vc + "/minilm-l6-v2-q8-seq512.vectors", bench)
    qs = [q for q in qs if q.gold]
    lab.attach_turns(qs, ev())
    return qs, budgets


def table(qs, variants_, budgets, base_name="base"):
    out = run(qs, variants_, budgets=budgets)
    for n, _ in variants_:
        if n == base_name:
            continue
        print(f"  {n:22s} any@1 {wl(out, base_name, n, 'any@1'):9s} any@5 {wl(out, base_name, n, 'any@5'):9s} "
              f"any@10 {wl(out, base_name, n, 'any@10'):8s} all@5 {wl(out, base_name, n, 'all@5'):9s} all@10 {wl(out, base_name, n, 'all@10'):9s} "
              + (f"turn k5 {wl(out, base_name, n, 'rec_k5', True):9s} k10 {wl(out, base_name, n, 'rec_k10', True)}" if out[n][1] else ""))
    return out


# ---- time phrases: the same patterns as src/time_query.rs ------------------
import re

_NUM = r"\d+|an?|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|(?:a\s+)?couple(?:\s+of)?|(?:a\s+)?few"
_MON = "january|february|march|april|may|june|july|august|september|october|november|december"
_TIME = [re.compile(p, re.I) for p in (
    rf"\b({_NUM})\s+(day|week|month|year)s?\s+(?:ago|back|before)\b",
    rf"\b(?:past|last|previous)\s+(?:({_NUM})\s+)?(day|week|month|year)s?\b",
    r"\bthis\s+(week|month|year)\b",
    r"\b(the\s+day\s+before\s+)?yesterday\b",
    r"\b(?:last|this\s+past)\s+(monday|tuesday|wednesday|thursday|friday|saturday|sunday)\b",
    rf"\b({_MON})\s+(\d{{1,2}})(?:st|nd|rd|th)?\b",
    rf"\b(in|during|early|mid|late|last)[\s-]+({_MON})\b",
)]


def strip_time(text):
    """The query without the phrases the date boost already scores."""
    for rx in _TIME:
        text = rx.sub(" ", text)
    return text


def lexical(bm_fn=None, time_strip=False, spread="source", evidence="source"):
    ident = ("w", lambda toks: toks)
    fn = bm_fn or ident

    def ranker(q):
        cos, _ = parts(q)
        query = strip_time(q.question) if time_strip else q.question
        if not lab.tokenize(query):
            query = q.question
        bm = bm25x(q, fn[0], fn[1], query=query)
        c = lab.fuse(q, cos, bm)
        if evidence == "source":
            c = lab.add_source_evidence(c, q.d_sess)
        if spread == "source":
            return lab.spread_sources(c, q.d_sess)
        ex = _exchange_ids(q)
        return spread_by(q, c, lambda i: (ex == ex[i]).astype(float))
    return ranker


def spread_rule(rule, bm_fn=None):
    """Spreading rules over the same pre-spread scores."""
    def ranker(q):
        cos, bm = parts(q)
        if bm_fn:
            bm = bm25x(q, *bm_fn)
        c = lab.add_source_evidence(lab.fuse(q, cos, bm), q.d_sess)
        ex = _exchange_ids(q)
        same = lambda i: (q.d_sess == q.d_sess[i])
        if rule == "exchange_or_sim":
            U = _unit(q)
            return spread_by(q, c, lambda i: np.where(ex == ex[i], 1.0, np.where(same(i), np.maximum(U @ U[i], 0.0), 0.0)))
        if rule == "page_then_depth":
            # First five picks as today (same-source decay); after that only
            # parts of one exchange compete.
            base_scores, base_order = lab.spread_sources(c, q.d_sess)
            head = [int(i) for i in base_order[:5]]
            taken = np.zeros(len(c), dtype=bool); taken[head] = True
            sc, order = spread_by(q, np.where(taken, -1.0, c), lambda i: (ex == ex[i]).astype(float))
            # picked parts of the head's exchanges still count against the tail
            tail = [int(i) for i in order if not taken[i]]
            return sc, np.array(head + tail)
        if rule == "share":
            # A pick costs its source the share of the source it used up:
            # decay ** (1 / drawers in source) per pick would vanish for long
            # sources, so use the share of *matching* drawers (bm25 > 0 or cos above median).
            n_src = np.bincount(q.d_sess, minlength=q.d_sess.max() + 1).astype(float)
            return spread_by(q, c, lambda i: np.where(ex == ex[i], 1.0, np.where(same(i), np.minimum(1.0, 8.0 / n_src[q.d_sess[i]]), 0.0)))
        raise ValueError(rule)
    return ranker


def rocchio(q, m=3):
    """One round of vector feedback: the query vector plus the mean of the
    top m drawers of the first pass, searched again over every drawer."""
    cos, bm = parts(q)
    _, order = lab.finish(q, lab.fuse(q, cos, bm))
    U = _unit(q)
    qn = q.qv / max(np.linalg.norm(q.qv), 1e-9)
    q2 = qn + U[order[:m]].mean(axis=0)
    q2 = q2 / max(np.linalg.norm(q2), 1e-9)
    cos2 = np.maximum(U @ q2, 0.0)
    return lab.finish(q, lab.fuse(q, (cos + cos2) / 2, bm))


def calibrated(mode, bm_fn=None, spread="source"):
    """Put both legs on one scale before the 0.65 / 0.35 mix."""
    def ranker(q):
        cos, bm = parts(q)
        if bm_fn:
            bm = bm25x(q, *bm_fn)
        raw = np.maximum(q._cos_raw, 0.0)
        nb = bm / bm.max() if bm.max() > 0 else bm
        if mode == "cos_max":          # cosine as a share of the best cosine
            c = raw / max(raw.max(), 1e-9)
        elif mode == "cos_minmax":
            lo, hi = raw.min(), raw.max()
            c = (raw - lo) / max(hi - lo, 1e-9)
        elif mode == "bm_by_cos":      # keywords scaled to the best cosine instead
            c = raw
            nb = nb * raw.max()
        elif mode == "zscore":
            c = (raw - raw.mean()) / max(raw.std(), 1e-9)
            pos = bm[bm > 0]
            nb = np.where(bm > 0, (bm - bm.mean()) / max(bm.std(), 1e-9), (0 - bm.mean()) / max(bm.std(), 1e-9))
            c = c / 6 + 0.5
            nb = nb / 6 + 0.5
        else:
            raise ValueError(mode)
        combined = np.maximum(c * lab.COS_W + nb * lab.BM_W + _extras(q), 0.0)
        combined = lab.add_source_evidence(combined, q.d_sess)
        if spread == "source":
            return lab.spread_sources(combined, q.d_sess)
        ex = _exchange_ids(q)
        U = _unit(q)
        return spread_by(q, combined, lambda i: np.where(ex == ex[i], 1.0, np.where(q.d_sess == q.d_sess[i], np.maximum(U @ U[i], 0.0), 0.0)))
    return ranker


def brief(qs, variants_, budgets):
    import io, contextlib
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        out = table(qs, variants_, budgets)
    L = buf.getvalue().splitlines()
    for i, l in enumerate(L):
        if l.startswith("    k1"):
            head = L[i - 2]
            print("   ", head.split(" n=")[0].strip().ljust(20), head.split("|")[0].split("n=")[1].strip(), "|", head.split("|")[1].strip(), "|", head.split("|")[3].strip())
            print("        ", l.strip())
        if l.startswith("  ") and "any@1 +" in l:
            print(l)
    return out
