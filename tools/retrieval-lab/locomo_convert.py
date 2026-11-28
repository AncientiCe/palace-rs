"""LoCoMo (locomo10.json) -> palace-bench canonical JSONL (the `beam` shape).

Each session becomes role/content turns so Palace chunks it the way it mines
any chat: speaker_a's turns are the "user" side, speaker_b's the reply. Every
turn's text starts with the speaker's name; an image turn carries its caption.
Evidence dia_ids are kept as `answer_turns` for turn-level scoring, and their
sessions as `answer_session_ids`. Category 5 (adversarial, no gold evidence)
and questions without evidence are written with empty gold and stay unscored.
"""
import json
import re
import sys
from datetime import datetime

CATEGORY = {1: "1-multi-hop", 2: "2-temporal", 3: "3-open-domain", 4: "4-single-hop", 5: "5-adversarial"}


def parse_date(text):
    # "1:56 pm on 8 May, 2023"
    m = re.match(r"\s*(\d+):(\d+)\s*(am|pm) on (\d+) (\w+), (\d{4})", text)
    if not m:
        return None
    hour, minute, ap, day, month, year = m.groups()
    hour = int(hour) % 12 + (12 if ap == "pm" else 0)
    dt = datetime.strptime(f"{day} {month} {year}", "%d %B %Y").replace(hour=hour, minute=int(minute))
    return dt.strftime("%Y-%m-%dT%H:%M:%SZ")


def main(src, dst):
    data = json.load(open(src, encoding="utf-8"))
    out = open(dst, "w", encoding="utf-8", newline="\n")
    n = 0
    for sample in data:
        conv = sample["conversation"]
        a = conv["speaker_a"]
        sessions, last_date = [], None
        numbers = sorted(int(k.split("_")[1]) for k in conv if re.fullmatch(r"session_\d+", k))
        for number in numbers:
            turns = []
            for turn in conv[f"session_{number}"]:
                text = turn.get("text", "")
                if turn.get("blip_caption"):
                    text = f"{text} [shares a photo: {turn['blip_caption']}]"
                turns.append({
                    "role": "user" if turn["speaker"] == a else "assistant",
                    "content": f"{turn['speaker']}: {text}",
                    "dia_id": turn["dia_id"],
                })
            date = parse_date(conv.get(f"session_{number}_date_time", ""))
            last_date = date or last_date
            sessions.append({"session_id": f"S{number}", "date": date, "turns": turns})
        for index, qa in enumerate(sample["qa"]):
            evidence = []
            for item in qa.get("evidence") or []:
                evidence += re.findall(r"D\d+:\d+", item)
            scored = qa["category"] != 5 and evidence
            gold_sessions = sorted({"S" + e[1:].split(":")[0] for e in evidence}) if scored else []
            out.write(json.dumps({
                "question_id": f"{sample['sample_id']}_q{index}",
                "question_type": CATEGORY[qa["category"]],
                "question": qa["question"],
                "question_date": last_date,
                "conversation_id": sample["sample_id"],
                "sessions": sessions,
                "answer_session_ids": gold_sessions,
                "answer_turns": evidence if scored else [],
            }, ensure_ascii=False) + "\n")
            n += 1
    print(f"wrote {n} questions to {dst}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
