"""Independent structural comparison of a JSON DAG fixture against the upstream original.
Checks done here from the JSON alone, not by the Rust consensus code:
first block is a genesis (no parents, DAA 0); topological order (every parent appears earlier);
unique hashes; blue score strictly exceeds and DAA score is not below every parent's; params invariants.
Prints shape statistics for comparison."""
import gzip, json, sys, statistics as st
def load(p):
    lines = gzip.open(p, "rt").read().splitlines()
    return json.loads(lines[0]), [json.loads(l) for l in lines[1:]]
def stats(path):
    params, blocks = load(path)
    seen = {}
    errs = []
    for i, b in enumerate(blocks):
        h = b["header"]; hid = h["hash"]
        parents = h["parentsByLevel"][0] if h.get("parentsByLevel") else []
        if i == 0:
            if parents or h["daaScore"] != 0: errs.append("first block is not a genesis")
        else:
            if not parents: errs.append(f"block {i} has no parents")
            for p in parents:
                if p not in seen: errs.append(f"block {i} parent not earlier"); break
                ph = seen[p]
                if not (h["blueScore"] > ph["blueScore"] and h["daaScore"] >= ph["daaScore"]):
                    errs.append(f"block {i} score not above parent"); break
        if hid in seen: errs.append(f"duplicate {hid}")
        seen[hid] = h
    br = params["blockrate"]
    if "shielded_anchor_depth" in br and not br["shielded_anchor_depth"] < br["max_shielded_anchor_age"] < br["pruning_depth"] - br["finality_depth"]:
        errs.append("anchor invariant")
    np = [len(b["header"]["parentsByLevel"][0]) for b in blocks[1:]]
    txs = [len(b["transactions"]) - 1 for b in blocks]
    tips = len(set(seen) - {p for b in blocks for p in (b["header"]["parentsByLevel"][0] if b["header"].get("parentsByLevel") else [])})
    return dict(blocks=len(blocks), txs=sum(txs), blocks_with_tx=sum(1 for t in txs if t), parents_mean=round(st.mean(np), 2),
                parents_max=max(np), multi_parent_share=round(sum(1 for n in np if n > 1) / len(np), 3), final_tips=tips,
                max_blue=max(h["blueScore"] for h in seen.values()), k=br["ghostdag_k"], pruning=br["pruning_depth"], errors=errs[:5])
for name, orig, new in [(a.split("=")[0], a.split("=")[1], a.split("=")[2]) for a in sys.argv[1:]]:
    print(name); print("  upstream:", stats(orig)); print("  kascade :", stats(new))
