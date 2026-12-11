"""Insert the two required BlockrateParams fields (shielded_anchor_depth, max_shielded_anchor_age) into line 1 of a
JSON DAG fixture. Every other byte is unchanged (asserted). Usage: add_blockrate_anchor_fields.py <blocks.json.gz> <anchor> <max_age>"""
import gzip, hashlib, json, sys
path, anchor, max_age = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
raw = gzip.open(path, "rb").read()
first, sep, rest = raw.partition(b"\n")
params = json.loads(first)
br = params["blockrate"]
assert "shielded_anchor_depth" not in br and "max_shielded_anchor_age" not in br
assert anchor < max_age < br["pruning_depth"] - br["finality_depth"], "fixture constraint violated"
tail = b'"coinbase_maturity":%d}' % br["coinbase_maturity"]
assert first.count(tail) == 1
new_first = first.replace(tail, b'"coinbase_maturity":%d,"shielded_anchor_depth":%d,"max_shielded_anchor_age":%d}' % (br["coinbase_maturity"], anchor, max_age))
p2 = json.loads(new_first)
p2["blockrate"].pop("shielded_anchor_depth"); p2["blockrate"].pop("max_shielded_anchor_age")
assert p2 == params, "only the two fields may change"
out = new_first + sep + rest
with open(path, "wb") as f:
    f.write(gzip.compress(out, compresslevel=9, mtime=0))
assert gzip.open(path, "rb").read().partition(b"\n")[2] == rest
print(path, "lines after 1 sha256", hashlib.sha256(rest).hexdigest()[:16], "unchanged; blockrate now", json.loads(new_first)["blockrate"])
