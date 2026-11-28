"""Porter stemmer (Porter 1980), plain implementation with a cache."""
_V = "aeiou"
_cache = {}


def _cons(w, i):
    c = w[i]
    if c in _V:
        return False
    if c == "y":
        return i == 0 or not _cons(w, i - 1)
    return True


def _m(stem):
    n, i, L = 0, 0, len(stem)
    while i < L and _cons(stem, i):
        i += 1
    while i < L:
        while i < L and not _cons(stem, i):
            i += 1
        if i >= L:
            break
        n += 1
        while i < L and _cons(stem, i):
            i += 1
    return n


def _vowel(stem):
    return any(not _cons(stem, i) for i in range(len(stem)))


def _dbl(w):
    return len(w) >= 2 and w[-1] == w[-2] and _cons(w, len(w) - 1)


def _cvc(w):
    L = len(w)
    return (L >= 3 and _cons(w, L - 3) and not _cons(w, L - 2) and _cons(w, L - 1)
            and w[-1] not in "wxy")


def _rep(w, rules, cond):
    for suf, rep in rules:
        if w.endswith(suf):
            stem = w[:len(w) - len(suf)]
            if cond(stem):
                return stem + rep
            return w
    return w


def stem(w):
    got = _cache.get(w)
    if got is not None:
        return got
    orig = w
    if len(w) <= 2 or not w.isascii() or not w.isalpha():
        _cache[orig] = w
        return w
    # 1a
    if w.endswith("sses"):
        w = w[:-2]
    elif w.endswith("ies"):
        w = w[:-2]
    elif w.endswith("ss"):
        pass
    elif w.endswith("s"):
        w = w[:-1]
    # 1b
    flag = False
    if w.endswith("eed"):
        if _m(w[:-3]) > 0:
            w = w[:-1]
    elif w.endswith("ed") and _vowel(w[:-2]):
        w = w[:-2]
        flag = True
    elif w.endswith("ing") and _vowel(w[:-3]):
        w = w[:-3]
        flag = True
    if flag:
        if w.endswith(("at", "bl", "iz")):
            w += "e"
        elif _dbl(w) and w[-1] not in "lsz":
            w = w[:-1]
        elif _m(w) == 1 and _cvc(w):
            w += "e"
    # 1c
    if w.endswith("y") and _vowel(w[:-1]):
        w = w[:-1] + "i"
    w = _rep(w, [("ational", "ate"), ("tional", "tion"), ("enci", "ence"), ("anci", "ance"),
                 ("izer", "ize"), ("abli", "able"), ("alli", "al"), ("entli", "ent"), ("eli", "e"),
                 ("ousli", "ous"), ("ization", "ize"), ("ation", "ate"), ("ator", "ate"),
                 ("alism", "al"), ("iveness", "ive"), ("fulness", "ful"), ("ousness", "ous"),
                 ("aliti", "al"), ("iviti", "ive"), ("biliti", "ble")], lambda s: _m(s) > 0)
    w = _rep(w, [("icate", "ic"), ("ative", ""), ("alize", "al"), ("iciti", "ic"), ("ical", "ic"),
                 ("ful", ""), ("ness", "")], lambda s: _m(s) > 0)
    for suf in ("al", "ance", "ence", "er", "ic", "able", "ible", "ant", "ement", "ment", "ent",
                "ion", "ou", "ism", "ate", "iti", "ous", "ive", "ize"):
        if w.endswith(suf):
            s = w[:len(w) - len(suf)]
            if _m(s) > 1 and (suf != "ion" or (s and s[-1] in "st")):
                w = s
            break
    if w.endswith("e"):
        s = w[:-1]
        if _m(s) > 1 or (_m(s) == 1 and not _cvc(s)):
            w = s
    if _m(w) > 1 and _dbl(w) and w[-1] == "l":
        w = w[:-1]
    _cache[orig] = w
    return w
