"""Offline, optional pre-launch Perch profile check. Python 3.10+.

The actual catalog and profile roots must be selected by the user. A stored
path is compared to that choice, never followed. Only the catalog family
and pointer are backed up. Backups contain sensitive content; keep them private.
"""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import sqlite3
import stat
import tempfile
from contextlib import closing
import sys

MB = 1024 ** 2
CATALOG = "catalog.sqlite3"
APP_ID = 0x50455243
MANIFEST = "profile-v2.json"
POINTER = ".perch-index.json"
MIGRATION = (".perch-copy.json", ".perch-relocate.json")
CATALOG_FILES = {CATALOG + suffix for suffix in
                 ("", "-wal", "-shm", "-journal", ".theme-pending", ".settings-pending")}


class Stop(Exception):
    pass


def require(ok, message):
    if not ok:
        raise Stop(message)


def idle():
    if os.name == "nt":
        import ctypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        check = kernel.OpenMutexW
        check.argtypes = (ctypes.c_ulong, ctypes.c_int, ctypes.c_wchar_p)
        check.restype = ctypes.c_void_p
        handle = check(0x100000, 0, r"Local\Perch.Desktop.Singleton")
        if handle:
            kernel.CloseHandle(ctypes.c_void_p(handle))
            raise Stop("请先从托盘完全退出 Perch。")
        require(ctypes.get_last_error() == 2, "无法确认 Perch 已关闭，请停止升级。")


def local(p):
    s = p.lstat()
    # Reject reparse points, offline files and recall-on-open/data attributes.
    require(not stat.S_ISLNK(s.st_mode) and not getattr(s, "st_file_attributes", 0) & 0x441400,
            "发现链接、重解析点或云端占位，请使用本机普通目录。")
    return s


def folder(arg, new=False):
    p = Path(arg).absolute()
    require(p.anchor and p != Path(p.anchor) and ".." not in p.parts and
            not str(p).startswith(("//", "\\\\")), "请选择本机的专用子目录。")
    if os.name == "nt":
        import ctypes
        require(ctypes.windll.kernel32.GetDriveTypeW(p.anchor) in (2, 3),
                "目标盘未就绪或不是本地磁盘，请恢复原盘符后再试。")
    checked = p.parent if new else p
    for part in (*reversed(checked.parents), checked):
        require(stat.S_ISDIR(local(part).st_mode), "请检查所选目录。")
    require(not new or not os.path.lexists(p), "备份目标已存在，已停止以免覆盖。")
    return p


def optional(path):
    try:
        return local(path)
    except FileNotFoundError:
        return None


def stamp(st):
    return (st.st_size, st.st_mtime_ns, st.st_dev, st.st_ino)


def inventory(roots):
    files = {}
    for role, root in roots.items():
        folder(root)
        for marker in MIGRATION:
            require(optional(root / marker) is None, "发现未完成的索引迁移，请在 Perch 中确认迁移状态。")
        if role == "profile":
            # This may be the portable application folder. Never enumerate it.
            names = [POINTER]
        else:
            # Look at the names only. Never recurse into Models or copy arbitrary files.
            names = []
            for child in root.iterdir():
                name = child.name
                if re.fullmatch(r"\.perch-[0-9a-f]{16}\.tmp(?:-wal|-shm|-journal)?", name, re.I):
                    raise Stop("发现未完成的迁移副本，请先用原版核实。")
                if name.casefold() == "models":
                    require(stat.S_ISDIR(local(child).st_mode), "Models 目录异常，已停止。")
                if name.casefold() in CATALOG_FILES:
                    require(name in CATALOG_FILES, "目录包含非标准名称的索引文件，请先核实。")
                    names.append(name)
        for name in names:
            info = optional(root / name)
            if info is None:
                require(name == POINTER, "资料文件已变化，请停止升级。")
                continue
            require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1,
                    "发现硬链接或特殊文件，请先核实。")
            if info.st_size and name.endswith(("-wal", "-journal")):
                raise Stop("仍有未合并的 SQLite 日志。请用原版正常打开后退出再试，不要删除日志。")
            files[(role, name)] = stamp(info)
    require(("index", CATALOG) in files, "未找到索引，请核对索引页所示位置，勿新建空库。")
    return files


def unique_keys(items):
    obj = dict(items)
    require(len(items) == len(obj), "位置记录或备份清单包含重复字段，请停止升级。")
    return obj


def location_id(roots, files):
    index, profile = roots["index"], roots["profile"]
    key = ("profile", POINTER)
    if key not in files:
        require(index == profile / "Data", "未找到迁移位置记录，请核对 --profile-root 与原始磁盘。")
        return None
    require(0 < files[key][0] < 65536, "索引位置记录大小异常。")
    with (profile / POINTER).open("rb") as stream:
        require(stamp(os.fstat(stream.fileno())) == files[key], "索引位置记录已发生变化。")
        obj = json.loads(stream.read(65536).decode("utf8"), object_pairs_hook=unique_keys)
    require(isinstance(obj, dict) and set(obj) == {"path", "id"} and
            isinstance(obj["id"], str) and re.fullmatch("[0-9a-fA-F]{16}", obj["id"]),
            "索引位置记录无效，请先核实。")
    path = obj["path"]
    if path is None:
        require(index == profile / "Data", "原资料库已迁回 Data，请核对索引位置。")
    else:
        require(isinstance(path, str) and Path(path).is_absolute() and
                Path(path).name == "Perch-Index" and Path(path) == index,
                "所选索引与迁移记录位置不同，请恢复原盘符并核对路径。")
    return obj["id"]


def metadata(path, quick, location):
    # An immutable URI never creates -shm or journal files. Use only on
    # quiescent databases without a nonempty WAL or hot rollback journal.
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA temp_store=MEMORY")
        require(db.execute("PRAGMA application_id").fetchone()[0] == APP_ID,
                "此索引标识与已知 Perch 格式不符，请核对所选资料库。")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        require(version in (24,25,26), "无法确认资料库格式，请确认资料库与当前版本兼容。")
        ids = db.execute("SELECT v FROM prefs WHERE k='index-location-id' LIMIT 2").fetchall()
        require((not ids and location is None) or
                (location and len(ids) == 1 and isinstance(ids[0][0], str) and
                 json.loads(ids[0][0]) == location),
                "资料库与索引位置记录的标识不同，或原位置记录缺失。请检查原始资料。")
        if quick:
            require(db.execute("PRAGMA quick_check(1)").fetchone() == ("ok",),
                    "数据库完整性检查未通过，请保留原件并停止升级。")
        counts = {}
        for name in ("prefs", "roots", "entries", "docs", "c", "vec"):
            row = db.execute("SELECT sql FROM sqlite_master WHERE type='table' AND name=?", (name,)).fetchone()
            if row and row[0] and row[0].lstrip().upper().startswith("CREATE TABLE"):
                counts[name] = db.execute(f'SELECT count(*) FROM "{name}"').fetchone()[0]
        return {"version": version, "counts": counts}


def copy_hash(source, target, size):
    digest = hashlib.sha256()
    with source.open("rb") as src:
        def transfer(sink):
            left = size
            while left:
                block = src.read(min(left, MB))
                require(block, "源文件已变化，请停止升级。")
                digest.update(block)
                if sink is not None:
                    sink.write(block)
                left -= len(block)
            require(not src.read(1), "源文件已变化，请停止升级。")
        if target:
            with target.open("xb") as sink:
                transfer(sink)
                sink.flush()
                os.fsync(sink.fileno())
        else:
            transfer(None)
    if target:
        require(copy_hash(target, None, size) == digest.hexdigest(), "备份复读校验失败。")
    return digest.hexdigest()


def fingerprint(s):
    return hashlib.sha256(s.encode("utf-8")).hexdigest()


def publish_manifest(out, result):
    # The final name signals a completed backup. A failed write, sync or
    # close must leave it absent, even if the JSON happened to be complete.
    pending = tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=out,
                                         prefix=".profile-", suffix=".tmp", delete=False)
    temp = Path(pending.name)
    try:
        with pending as f:
            json.dump(result, f)
            f.flush()
            os.fsync(f.fileno())
        require(json.loads(temp.read_text(encoding="utf-8"), object_pairs_hook=unique_keys) == result,
                "备份清单复读校验失败。")
        # No replacing a file that appeared while preparing the backup.
        if os.name == "nt":
            os.rename(temp, out / MANIFEST)
            temp = None
        else:
            os.link(temp, out / MANIFEST)
    finally:
        if temp is not None:
            temp.unlink(missing_ok=True)


def run(args):
    idle()
    index = folder(args.index)
    require(index.name.casefold() in ("data", "perch-index"), "请指定 Data 或 Perch-Index 资料目录。")
    if args.home:
        home = Path(args.home).absolute()
        require(home.name.casefold() == "data", "--home 只能指定原 Data 目录。")
        profile = folder(home.parent)
    elif args.profile_root:
        profile = folder(args.profile_root)
    else:
        require(index.name.casefold() == "data", "外迁索引请用 --profile-root 指定原 Local 或便携根目录。")
        profile = folder(index.parent)
    roots = {"index": index, "profile": profile}
    out = folder(args.backup, True) if args.backup else None
    compare = folder(args.compare) if args.compare else None
    for target in (out, compare):
        if target:
            for root in roots.values():
                require(not (target.is_relative_to(root) or root.is_relative_to(target)),
                        "备份目录与资料目录必须彼此独立。")
    initial = inventory(roots)
    location = location_id(roots, initial)
    print("仅核对索引库、关联日志、待保存设置及位置记录。Models、其他文件和外置模型请另行备份。")
    total = sum(m[0] for m in initial.values())
    require(1 <= args.limit_gib <= 256 and total <= args.limit_gib * 1024 * MB,
            "所选资料超出保护脚本处理上限，请核对大小后调整 --limit-gib（1 至 256）。")
    info = metadata(roots["index"] / CATALOG, args.quick_check, location)
    print("索引格式", info["version"], "已核对的表行数", info["counts"])
    print("已选资料文件", len(initial), "合计 MiB", round(total / MB, 2))
    identity = {k: fingerprint(os.path.normcase(str(v))) for k, v in roots.items()}
    if compare:
        manifest = compare / MANIFEST
        st = local(manifest)
        require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_size <= MB, "备份清单格式异常。")
        expected = json.loads(manifest.read_text(encoding="utf-8"), object_pairs_hook=unique_keys)
        require(isinstance(expected, dict) and expected.get("locations") == identity,
                "资料库位置与备份时不同，请检查原始盘符、目录和 --profile-root。")
        copies = {role: folder(compare / role) for role in roots}
        require(set(inventory(copies)) == set(initial), "资料文件清单有变化，请暂停并核实。")
    if out:
        require(shutil.disk_usage(out.parent).free > total + 256 * MB,
                "空间不足，需另外保留至少 256 MiB 可用空间。")
        out.mkdir(mode=0o700)
        for role in roots:
            (out / role).mkdir(mode=0o700)
    marks = {}
    for (role, name), (size, mtime, dev, inode) in initial.items():
        source = roots[role] / name
        require(stamp(local(source)) == initial[(role, name)], "源文件已变化，请先核实。")
        dest = out / role / name if out else None
        sha = copy_hash(source, dest, size)
        if compare:
            require(copy_hash(copies[role] / name, None, size) == sha,
                    "当前文件与备份内容有差异。若已启动 Perch，后台索引也可能带来正常变化。")
        marks[fingerprint(role + "/" + name)] = [size, sha]
    idle()
    require(inventory(roots) == initial, "检查期间文件已变化，请停止并核实。")
    result = {"locations": identity, "sqlite": info, "files": marks}
    if out:
        require(metadata(out / "index" / CATALOG, args.quick_check, location) == info, "备份库元数据不匹配。")
        publish_manifest(out, result)
        print("已创建本机备份并逐文件复读核对。备份含敏感资料，请勿上传。")
    elif compare:
        require(expected == result, "来源或备份与清单不同，需人工核对。")
        print("所选目录、索引元数据和全部已选文件与升级前备份一致。")
    else:
        print("只读检查完成。没有创建备份。")


def main(argv=None):
    p = argparse.ArgumentParser(description="完全退出 Perch 后核对当前资料库。不会迁移、覆盖或自动恢复文件。")
    p.add_argument("index", help="索引页所示实际 Data 或 Perch-Index 目录")
    root = p.add_mutually_exclusive_group()
    root.add_argument("--profile-root", help="安装版 Local 或便携版程序根目录，外迁索引必须指定")
    root.add_argument("--home", help="兼容参数，原 Data 路径，仅取其父目录定位迁移记录")
    group = p.add_mutually_exclusive_group()
    group.add_argument("--backup", help="新备份目录，父目录必须已存在")
    group.add_argument("--compare", help="升级后首次运行之前，与上一步备份目录严格比对")
    p.add_argument("--limit-gib", type=int, default=8, help="限制读取和复制的总文件大小，默认 8 GiB")
    p.add_argument("--quick-check", action="store_true", help="同时运行 SQLite quick_check")
    try:
        run(p.parse_args(argv))
        return 0
    except Stop as exc:
        print(str(exc), file=sys.stderr)
    except FileNotFoundError:
        print("目录、原盘符或备份清单缺失，请恢复原位置并停止升级。", file=sys.stderr)
    except (OSError, sqlite3.Error, ValueError, OverflowError, RecursionError):
        print("核对未完成，请停止升级并检查权限、剩余空间、占用及数据库。无清单的备份不可用于恢复。", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
