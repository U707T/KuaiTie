#!/usr/bin/env python3
"""Generate synthetic KuaiTie / uTools-shaped migration fixtures.

Everything is produced here from literals and generated PNG bytes: no real
backup, database, screenshot or note is read, and no personal data is present.

Written under the output directory:

  backup.json             Valid backup. Must pass kuaitie-core read_legacy_backup.
  backup-duplicate.json   Negative fixture: two text items share the same trimmed
                          body, so the importer must reject it (重复正文分支).
  attachments/*.png       Generated attachments referenced by backup.json.

Branches covered by the valid fixture: text, code (contentType/codeLang),
image, image shared by two items (one attachment blob), item without tags,
item without remark, attachment referenced by no item (kept with a warning),
usage records, and both tombstone shapes (plain string and {_id} object).

Core expects attachment digests as `md5-` + base64(md5(file bytes)), 24 chars
ending in "==", plus an independently checked SHA-256 of the same bytes.
"""
import base64
import binascii
import hashlib
import json
import struct
import sys
import zlib
from pathlib import Path

FORMAT = "utools-collection-backup"
FORMAT_VERSION = 1
TAG_ICON = "tag.png"
# KuaiTie's importer accepts tag names up to this many characters
# (`MAX_TAG_NAME_CHARS` in crates/kuaitie-core/src/lib.rs); only the in-app
# editor still limits new names to 60. Older real backups contain longer names,
# so the fixture self-check must use the importer's limit, not the editor's.
MAX_TAG_NAME_CHARS = 512


def png(width, height, rgb):
    """Minimal truecolor PNG with a solid fill."""

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    raw = b"".join(b"\x00" + bytes(rgb) * width for _ in range(height))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def digest_of(data):
    """Same shape as the original plugin: `md5-` + base64 of the MD5 digest."""
    return "md5-" + base64.b64encode(hashlib.md5(data).digest()).decode("ascii")


def attachment(rel_path, data):
    return {
        "digest": digest_of(data),
        "contentType": "image/png",
        "length": len(data),
        "file": rel_path,
        "sha256": hashlib.sha256(data).hexdigest(),
        "md5Verified": True,
    }


def text_item(ident, content, remark, code_lang, tag_codes, created_ms):
    return {
        "id": ident,
        "type": "text",
        "content": content,
        "remark": remark,
        "contentType": "code" if code_lang else "",
        "codeLang": code_lang or "",
        "createdMs": created_ms,
        "rev": "1-fixture",
        "tags": [{"code": code} for code in tag_codes],
    }


def image_item(ident, att, remark, tag_codes, created_ms):
    return {
        "id": ident,
        "type": "image",
        "content": "",
        "remark": remark,
        "contentType": "",
        "codeLang": "",
        "createdMs": created_ms,
        "rev": "1-fixture",
        "tags": [{"code": code} for code in tag_codes],
        "image": {"digest": att["digest"], "contentType": att["contentType"]},
    }


def build():
    """Returns (backup dict, {relative path: bytes})."""
    tag_codes = ["a" * 32, "b" * 32, "c" * 32]
    tags = [
        {
            "code": tag_codes[0],
            "name": "编程",
            "explain": "标签",
            "icon": TAG_ICON,
            "rev": "1-fixture",
        },
        {
            "code": tag_codes[1],
            "name": "中文标签",
            "explain": "标签",
            "icon": TAG_ICON,
            "rev": "1-fixture",
        },
        {
            # Deliberately unused by any item.
            "code": tag_codes[2],
            "name": "未使用标签",
            "explain": "标签",
            "icon": TAG_ICON,
            "rev": "1-fixture",
        },
    ]

    blobs = {}
    atts = []
    for idx, rgb in enumerate([(255, 148, 38), (80, 130, 230), (80, 180, 140), (150, 110, 220)]):
        data = png(16, 12, rgb)
        rel = "attachments/sample-{0}.png".format(idx)
        blobs[rel] = data
        atts.append(attachment(rel, data))

    base = 1700000000000
    items = [
        text_item(
            "collection/collect/1",
            'fn main() {\r\n    println!("KuaiTie fixture");\r\n}',
            "Rust 合成示例",
            "rust",
            [tag_codes[0]],
            base + 1,
        ),
        text_item(
            "collection/collect/2",
            "第一行合成正文\n第二行合成正文\n   第三行带共同缩进",
            "多行合成示例",
            "",
            [tag_codes[0], tag_codes[1]],
            base + 2,
        ),
        text_item(
            "collection/collect/3",
            "无标签的合成纯文本。",
            "",
            "",
            [],
            base + 3,
        ),
        text_item(
            "collection/collect/4",
            "百分号 100% 与 $变量 与 <b>标签</b> 都按纯文本处理",
            "",
            "",
            [tag_codes[1]],
            base + 4,
        ),
        # Two image items share one attachment blob (same digest, one file).
        image_item(
            "collection/collect/5",
            atts[0],
            "橙色合成图片（与下一条共用附件）",
            [tag_codes[0]],
            base + 5,
        ),
        image_item("collection/collect/6", atts[0], "共用同一附件的第二个条目", [], base + 6),
        image_item(
            "collection/collect/7",
            atts[1],
            "蓝色合成图片",
            [tag_codes[0], tag_codes[1]],
            base + 7,
        ),
        # Image without remark and without tags.
        image_item("collection/collect/8", atts[2], "", [], base + 8),
        # atts[3] is written to disk but referenced by no item: must be kept
        # with an "unreferenced attachment" warning.
    ]

    usage = [
        {"itemId": "collection/collect/1", "count": 3, "useAtMs": base + 11, "rev": "3-fixture"},
        {"itemId": "collection/collect/5", "count": 1, "useAtMs": base + 12, "rev": "1-fixture"},
    ]

    backup = {
        "format": FORMAT,
        "formatVersion": FORMAT_VERSION,
        "exportedAt": "2026-12-22T00:00:00+08:00",
        "app": {"name": "synthetic fixture", "version": "1.0"},
        "source": {
            "databaseType": "synthetic",
            "note": "由 scripts/make_fixture.py 生成，不包含任何真实数据",
        },
        "counts": {"items": len(items), "tags": len(tags), "attachments": len(atts)},
        "tags": tags,
        "items": items,
        "usage": usage,
        "attachments": atts,
        "deleted": {
            # Both tombstone shapes accepted by core (plain string and {_id}).
            "collectionTombstones": ["collection/collect/deleted-sample"],
            "tagTombstones": [{"_id": "//feature/collection/" + "d" * 32}],
        },
    }
    return backup, blobs


def check(root, path, expect_rejected_duplicate):
    """Independent re-implementation of the checks core performs before writing."""
    problems = []
    raw = json.loads(Path(path).read_text(encoding="utf-8"))

    for key in ("format", "formatVersion", "tags", "items", "usage", "attachments", "deleted"):
        if key not in raw:
            problems.append("缺少 core 必需的顶层字段: " + key)
    if problems:
        return problems, {}

    if raw.get("format") != FORMAT or raw.get("formatVersion") != FORMAT_VERSION:
        problems.append("format/formatVersion 不符合 core 的期望")

    tag_codes, tag_names = set(), set()
    for tag in raw["tags"]:
        name = tag["name"]
        if not name.strip() or len(name) > MAX_TAG_NAME_CHARS:
            problems.append("标签名长度无效: " + repr(name))
        if tag["code"] in tag_codes:
            problems.append("重复标签代码: " + tag["code"])
        if name in tag_names:
            problems.append("重复标签名: " + repr(name))
        tag_codes.add(tag["code"])
        tag_names.add(name)

    root_resolved = Path(root).resolve()
    digests, sizes = set(), {}
    for att in raw["attachments"]:
        missing = [k for k in ("digest", "contentType", "length", "file") if k not in att]
        if missing:
            problems.append(
                "附件缺少必需字段 {0}: {1}".format(",".join(missing), att.get("digest"))
            )
            continue
        enc = att["digest"]
        if not enc.startswith("md5-"):
            problems.append("附件摘要缺少 md5- 前缀: " + enc)
            continue
        body = enc[4:]
        if len(body) != 24 or not body.endswith("=="):
            problems.append("附件摘要长度/填充无效: " + enc)
            continue
        try:
            decoded = base64.b64decode(body, validate=True)
        except (binascii.Error, ValueError):
            problems.append("附件摘要不是合法 base64: " + enc)
            continue
        if len(decoded) != 16:
            problems.append("附件摘要解码后不是 16 字节: " + enc)
            continue
        file_path = (root_resolved / att["file"]).resolve()
        if root_resolved not in file_path.parents:
            problems.append("附件路径越过备份目录: " + att["file"])
            continue
        if not file_path.is_file():
            problems.append("附件文件不存在: " + att["file"])
            continue
        data = file_path.read_bytes()
        if hashlib.md5(data).digest() != decoded:
            problems.append("附件 MD5 与其摘要不一致: " + att["file"])
        if len(data) != att["length"] or len(data) <= 0:
            problems.append("附件长度字段不一致: " + att["file"])
        if hashlib.sha256(data).hexdigest() != att["sha256"]:
            problems.append("附件 SHA-256 自述不一致: " + att["file"])
        if att["contentType"] not in ("image/png", "image/jpeg", "image/jpg"):
            problems.append("附件类型不受支持: " + att["contentType"])
        if att["digest"] in digests:
            problems.append("重复附件摘要: " + att["digest"])
        digests.add(att["digest"])
        sizes[att["digest"]] = att["contentType"]

    ids, bodies, duplicate_bodies = set(), set(), 0
    for item in raw["items"]:
        ident = item["id"]
        if not ident or len(ident) > 256:
            problems.append("条目 ID 长度无效: " + repr(ident))
        if ident in ids:
            problems.append("重复条目 ID: " + ident)
        ids.add(ident)
        if not isinstance(item.get("createdMs"), int):
            problems.append("条目缺少 createdMs: " + ident)
        links = [t["code"] for t in item.get("tags") or []]
        for code in links:
            if code not in tag_codes:
                problems.append("条目引用不存在的标签: " + ident)
        if len(set(links)) != len(links):
            problems.append("条目内重复标签: " + ident)
        if item.get("type") == "image":
            image = item.get("image")
            if not image:
                problems.append("图片条目缺少附件引用: " + ident)
                continue
            if image["digest"] not in sizes:
                problems.append("图片条目引用不存在的附件: " + ident)
            elif sizes[image["digest"]] != image["contentType"]:
                problems.append("图片条目类型与附件不一致: " + ident)
        else:
            body = (item.get("content") or "").strip()
            # Whitespace-only bodies are historical data core now keeps on
            # purpose (see `whitespace_only_text_note_is_preserved_on_import`),
            # and they never take part in the duplicate-body check.
            if body and body in bodies:
                duplicate_bodies += 1
            bodies.add(body)

    seen_usage = set()
    for use in raw["usage"]:
        if use["itemId"] not in ids:
            problems.append("使用记录引用不存在的条目: " + use["itemId"])
        if use["itemId"] in seen_usage:
            problems.append("同一使用记录重复出现: " + use["itemId"])
        if use["count"] < 0:
            problems.append("使用次数为负: " + use["itemId"])
        seen_usage.add(use["itemId"])

    referenced = {
        i["image"]["digest"] for i in raw["items"] if i.get("type") == "image" and i.get("image")
    }
    unreferenced = sorted(digests - referenced)
    image_items = [i for i in raw["items"] if i.get("type") == "image"]
    per_digest = {}
    for item in image_items:
        code = item["image"]["digest"]
        per_digest[code] = per_digest.get(code, 0) + 1
    shared = sum(1 for count in per_digest.values() if count > 1)

    if expect_rejected_duplicate:
        if duplicate_bodies == 0:
            problems.append("负向样本缺少重复正文，无法验证拒绝分支")
    elif duplicate_bodies:
        problems.append("正向样本出现了 {0} 处重复正文，core 会拒绝导入".format(duplicate_bodies))

    return problems, {
        "items": len(raw["items"]),
        "text_items": len(raw["items"]) - len(image_items),
        "image_items": len(image_items),
        "tags": len(raw["tags"]),
        "attachments": len(raw["attachments"]),
        "unreferenced_attachments": len(unreferenced),
        "shared_attachment_digests": shared,
    }


def main(argv):
    if len(argv) > 2 or (len(argv) == 2 and argv[1] in ("-h", "--help")):
        print("用法: python scripts/make_fixture.py [输出目录]")
        return 0 if len(argv) == 2 else 2
    out = Path(argv[1] if len(argv) == 2 else "fixture")
    (out / "attachments").mkdir(parents=True, exist_ok=True)

    backup, blobs = build()
    for rel, data in blobs.items():
        (out / rel).write_bytes(data)
    valid_path = out / "backup.json"
    valid_path.write_text(json.dumps(backup, ensure_ascii=False, indent=2), encoding="utf-8")

    # Negative fixture: same directory, one extra text item repeating an existing
    # body, so the importer must stop with 重复正文.
    negative = json.loads(json.dumps(backup))
    repeated = next(i for i in negative["items"] if i["type"] == "text")
    clone = json.loads(json.dumps(repeated))
    clone["id"] = "collection/collect/duplicate-body"
    clone["content"] = "  " + repeated["content"] + "  "
    clone["tags"] = []
    negative["items"].append(clone)
    negative["counts"]["items"] = len(negative["items"])
    invalid_path = out / "backup-duplicate.json"
    invalid_path.write_text(json.dumps(negative, ensure_ascii=False, indent=2), encoding="utf-8")

    failures = []
    valid_problems, valid_stats = check(out, valid_path, expect_rejected_duplicate=False)
    failures.extend("backup.json: " + p for p in valid_problems)
    invalid_problems, _ = check(out, invalid_path, expect_rejected_duplicate=True)
    failures.extend("backup-duplicate.json: " + p for p in invalid_problems)

    if failures:
        for line in failures:
            print("FAIL " + line, file=sys.stderr)
        return 1

    print("synthetic fixture: {0}".format(out))
    print(
        "  backup.json: {items} items ({text_items} text / {image_items} image), {tags} tags, "
        "{attachments} attachments, {unreferenced_attachments} unreferenced, "
        "{shared_attachment_digests} shared digest(s)".format(
            **valid_stats
        )
    )
    print("  backup-duplicate.json: negative sample (duplicate body, import must fail)")
    print("  self-check: digests, sha256, sizes, paths, references all consistent")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
