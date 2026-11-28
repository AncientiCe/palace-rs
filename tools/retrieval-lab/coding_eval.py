"""The 51-question coding-agent eval (tests/common/coding_eval.rs) with every
intent and phrase boost off: plain hybrid ranking."""
import re
import sys
import numpy as np
import emb
import lab
import variants as v


def load(path="tests/common/coding_eval.rs"):
    src = open(path, encoding="utf-8").read()
    docs = re.findall('EvalDoc { id: "([^"]+)", room: "([^"]+)", text: "([^"]*)" }'.replace("{", "[{]").replace("}", "[}]"), src)
    questions = re.findall(r'query: "([^"]*)",\s*gold_source: "([^"]+)",\s*category: "([^"]+)"', src)
    texts = [d[2] for d in docs]
    V = emb.embed(texts)
    QV = emb.embed([q[0] for q in questions])
    out = []
    for qi, (question, gold, cat) in enumerate(questions):
        q = lab.Q()
        q.qid, q.qtype, q.question, q.gold = f"c{qi}", cat, question, {gold}
        q.sess_ids = [d[0] for d in docs]
        q.d_sess = np.arange(len(docs), dtype=np.int32)
        q.d_chunk = np.zeros(len(docs), dtype=np.int32)
        q.d_key = [f"coding{i}" for i in range(len(docs))]
        q.texts, q.V, q.qv = texts, V, QV[qi]
        q.rust = {n: np.zeros(len(docs)) for n in ("coding_boost", "preference_match", "date_boost")}
        q.tokens = np.array([len(t) // 4 for t in texts])
        q.gold_turns = []
        out.append(q)
    return out


if __name__ == "__main__":
    qs = load()
    print(len(qs), "questions over", len(qs[0].texts), "documents")
    P, S = ("p", v.porter_stem), ("s", v.s_stem)
    VAR = [("hybrid, no boosts", v.base), ("bm25 only", v.bm_only), ("cosine only", v.cos_only),
           ("s_stem", v.lexical(S)), ("porter", v.lexical(P)), ("rrf60", v.rrf), ("cos_max", v.calibrated("cos_max"))]
    res = {n: lab.metrics(qs, f, ks=(1, 3, 5), label=n)[1] for n, f in VAR}
    b = res["hybrid, no boosts"]
    for n, _ in VAR[1:]:
        print(f"  {n}: any@1 +{sum(res[n][k]['any@1'] > b[k]['any@1'] for k in b)}/-{sum(res[n][k]['any@1'] < b[k]['any@1'] for k in b)}")
    print("misses at 1 (hybrid, no boosts):")
    for q in qs:
        if not b[q.qid]["any@1"]:
            _, o = v.base(q)
            gold = next(iter(q.gold))
            print("  ", q.qtype, "|", q.question, "| gold", gold, "| got", q.sess_ids[o[0]], "| gold rank", [q.sess_ids[i] for i in o].index(gold) + 1)
