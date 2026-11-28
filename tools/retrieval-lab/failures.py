"""Why gold evidence is missed: one category per missed gold item."""
import sys
from collections import Counter, defaultdict
import numpy as np
import lab
import variants as v


def rank_of(scores):
    r = np.empty(len(scores), dtype=int)
    r[np.argsort(-scores, kind="stable")] = np.arange(1, len(scores) + 1)
    return r


def classify(q, k=5):
    """One row per gold session missing from the top-k sessions."""
    cos, bm = v.parts(q)
    _, order = v.base(q)
    sess = lab.session_order(q, order)
    top = set(sess[:k])
    missing = [g for g in q.gold if g not in top]
    rows = []
    if not missing:
        return rows
    rc, rb = rank_of(q._cos_raw), rank_of(bm)
    # session-level leg ranks: rank of a session by its best drawer on each leg
    def sess_rank(r):
        best = defaultdict(lambda: 10 ** 9)
        for i, s in enumerate(q.d_sess):
            best[q.sess_ids[int(s)]] = min(best[q.sess_ids[int(s)]], r[i])
        ordered = sorted(best, key=best.get)
        return {s: i + 1 for i, s in enumerate(ordered)}
    sc, sb = sess_rank(rc), sess_rank(rb)
    pos = {s: i + 1 for i, s in enumerate(sess)}
    for g in missing:
        c, b, f = sc.get(g, 999), sb.get(g, 999), pos.get(g, 999)
        if len(q.gold) > k:
            cat = "more gold than K"
        elif c <= k and b <= k:
            cat = "both legs had it, lost in ranking rules"
        elif c <= k:
            cat = "dense had it, keywords pulled others up"
        elif b <= k:
            cat = "keywords had it, dense pulled others up"
        elif c <= 2 * k or b <= 2 * k or f <= 2 * k:
            cat = "near miss (rank 6-10 on a leg or fused)"
        else:
            cat = "weak on both legs (evidence is an aside)"
        rows.append((cat, g, f, c, b))
    return rows


def report(name, k=5, show=3):
    qs, _ = v.dataset(name)
    cats, types = Counter(), defaultdict(Counter)
    examples = defaultdict(list)
    missed_q = 0
    for q in qs:
        rows = classify(q, k)
        if rows:
            missed_q += 1
        for cat, g, f, c, b in rows:
            cats[cat] += 1
            types[q.qtype][cat] += 1
            if len(examples[cat]) < show:
                examples[cat].append(f"{q.qid} [{q.qtype}] {q.question[:90]!r} gold={len(q.gold)} fused={f} dense={c} bm25={b}")
    total = sum(cats.values())
    print(f"===== {name}: {missed_q} of {len(qs)} questions miss a gold session in the top {k}; {total} gold sessions missed")
    for cat, n in cats.most_common():
        print(f"  {n:4d} ({n / max(total, 1):.0%})  {cat}")
        for e in examples[cat]:
            print("         ", e)
    print("  by question type:")
    for t in sorted(types):
        print(f"    {t:28s}", dict(types[t].most_common()))


if __name__ == "__main__":
    for n in sys.argv[1:]:
        report(n)
