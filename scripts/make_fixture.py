#!/usr/bin/env python3
"""Generate a fully synthetic KuaiTie/uTools-shaped backup. No personal data."""
import base64
import hashlib
import json
from pathlib import Path
import struct
import sys
import zlib

root = Path(sys.argv[1] if len(sys.argv) > 1 else "fixture")
(root / "attachments").mkdir(parents=True, exist_ok=True)

def png(color):
    w, h = 16, 12
    raw = b"".join(b"\x00" + bytes(color) * w for _ in range(h))
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")

def tag(code, name):
    return dict(code=code, name=name, explain="标签", icon="tag.png", rev="1-fixture", rawId="//feature/collection/" + code)

tags = [tag("a" * 32, "编程"), tag("b" * 32, "中文标签"), tag("c" * 32, "未使用")]
attachments, items = [], []
for idx, color in enumerate([(255, 148, 38), (80, 130, 230), (80, 180, 140), (150, 110, 220)]):
    data = png(color)
    digest = hashlib.sha256(data).hexdigest()
    (root / "attachments" / f"sample-{idx}.png").write_bytes(data)
    attachments.append(dict(digest=digest, contentType="image/png", length=len(data), file=f"attachments/sample-{idx}.png", sha256=digest, md5Verified=False))

sample_items = [
    ("collection/collect/1", "text", "fn main() {\r\n    println!(\"KuaiTie\");\r\n}", "Rust 示例", "code", "rust", [tags[0]["code"]]),
    ("collection/collect/2", "text", "第一行正文\n第二行正文\n   第三行缩进", "合成多行示例", None, None, [tags[0]["code"], tags[1]["code"]]),
    ("collection/collect/3", "text", "未分类的纯文本。", None, None, None, []),
    ("collection/collect/4", "text", "100% [literal] $(not-shell) <b>text</b>", None, None, None, [tags[1]["code"]]),
    ("collection/collect/5", "image", None, "橙色合成测试图片", None, None, [tags[0]["code"]]),
    ("collection/collect/6", "image", None, None, None, None, [tags[1]["code"]]),
    ("collection/collect/7", "image", None, "未被条目引用的附件（应保留）", None, None, []),
]
for idx, (ident, kind, content, remark, ct, lang, tagrefs) in enumerate(sample_items):
    raw = {"_id": ident, "_rev": "1-fixture", "tags": tagrefs}
    if kind == "image":
        digest = attachments[idx - 4]["digest"]
        image = {"digest": digest, "contentType": "image/png"}
        raw["image"] = {"digest": digest, "contentType": "image/png"}
    else:
        raw["content"] = content
        if lang:
            raw["codeLang"] = lang
            raw["contentType"] = "code"
    if remark:
        raw["remark"] = remark
    items.append(dict(id=ident, shortId=ident.rsplit("/", 1)[-1], type=kind, content=content, remark=remark, contentType=ct, codeLang=lang,
                      createdMs=1700000000000 + idx, createdAt="2023-11-14T22:13:20Z", tags=[dict(code=c, name=next(t["name"] for t in tags if t["code"] == c)) for c in tagrefs],
                      image=image if kind == "image" else None, rev="1-fixture", raw=raw))
usage = [dict(itemId="collection/collect/1", count=3, useAtMs=1700000000500, rev="3-fixture", raw={"_id": "collection/use_collect/1", "count": 3, "useAt": 1700000000500, "_rev": "3-fixture"})]
backup = dict(format="utools-collection-backup", formatVersion=1, exportedAt="2026-12-22T00:00:00+08:00", app=dict(name="synthetic", version="1.0"), source=dict(databaseType="synthetic", note="不包含个人数据"), counts=dict(items=len(items), tags=len(tags)), tags=tags, items=items, usage=usage, attachments=attachments, deleted=dict(collectionTombstones=["collection/collect/deleted-sample"], tagTombstones=["//feature/collection/deleted-sample"]))
(root / "backup.json").write_text(json.dumps(backup, ensure_ascii=False, indent=2), encoding="utf-8")
print(f"Synthetic backup: {len(items)} items, {len(tags)} tags, {len(attachments)} blobs ({root})")
