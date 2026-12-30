#!/usr/bin/env python3
"""Live end-to-end verification for Local Models:
  Part A: Real Ollama pull + agent chat + /api/ps verification (num_ctx >= 16384, keep_alive ~5m).
  Part B: Real ComfyUI AST node definition validation for GET /api/local-models/workflows/sample.

Usage:
  python3 scripts/test-local-models-live.py <osminiai_bin> <out_dir> <comfyui_repo_dir>
"""
import ast
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Set, Tuple

OLLAMA_BASE = "http://127.0.0.1:11434"
OLLAMA_V1 = f"{OLLAMA_BASE}/v1"
MODEL_ID = "coding-qwen35-0.8b"
PULLED_TAG = "qwen3.5:0.8b"


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(
    base_url: str,
    path: str,
    method: str = "GET",
    payload: Any = None,
    extra_headers: Optional[Dict[str, str]] = None,
    timeout: float = 30.0,
) -> Tuple[int, Any]:
    data = None
    headers: Dict[str, str] = {}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if extra_headers:
        headers.update(extra_headers)
    req = urllib.request.Request(f"{base_url}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8")
            return resp.status, json.loads(body) if body else {}
    except urllib.error.HTTPError as err:
        body = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(body)
        except Exception:
            parsed = {"raw": body}
        return err.code, parsed


_RFC3339_RE = re.compile(
    r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d+))?(Z|[+-]\d{2}:\d{2})$"
)


def parse_rfc3339(ts: str) -> datetime:
    """Parse RFC3339 / Go RFC3339Nano timestamps safely across Python versions."""
    raw = ts.strip()
    m = _RFC3339_RE.match(raw)
    if not m:
        if raw.endswith("Z"):
            raw = raw[:-1] + "+00:00"
        return datetime.fromisoformat(raw).astimezone(timezone.utc)
    base, frac, tz = m.groups()
    if frac:
        micro = (frac + "000000")[:6]
        iso = f"{base}.{micro}"
    else:
        iso = base
    iso += "+00:00" if tz == "Z" else tz
    return datetime.fromisoformat(iso).astimezone(timezone.utc)


def ollama_tag_matches(loaded_name: str, expected_tag: str) -> bool:
    loaded = loaded_name.strip().lower()
    want = expected_tag.strip().lower()
    if not loaded or not want:
        return False
    return (
        loaded == want
        or loaded.startswith(f"{want}-")
        or loaded.startswith(f"{want}_")
        or (":" not in want and loaded == f"{want}:latest")
    )


# ---------------------------------------------------------------------------
# Part B: ComfyUI Python AST parser (supports both V1 INPUT_TYPES & V3 Schema)
# ---------------------------------------------------------------------------


def _str_const(node: ast.AST) -> Optional[str]:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    return None


def _bool_const(node: ast.AST) -> Optional[bool]:
    if isinstance(node, ast.Constant) and isinstance(node.value, bool):
        return node.value
    return None


def _eval_string_list(
    node: ast.AST,
    local_lists: Dict[str, Optional[List[str]]],
    class_consts: Dict[str, List[str]],
    module_consts: Dict[str, List[str]],
) -> Optional[List[str]]:
    """Resolve an AST expression to a static list of strings if fully static, else None."""
    if isinstance(node, (ast.List, ast.Tuple)):
        out: List[str] = []
        for elt in node.elts:
            s = _str_const(elt)
            if s is None:
                return None
            out.append(s)
        return out

    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left = _eval_string_list(node.left, local_lists, class_consts, module_consts)
        right = _eval_string_list(node.right, local_lists, class_consts, module_consts)
        if left is not None and right is not None:
            return left + right
        return None

    if isinstance(node, ast.Name):
        if node.id in local_lists:
            return local_lists[node.id]
        if node.id in module_consts:
            return list(module_consts[node.id])
        return None

    if isinstance(node, ast.Attribute):
        if isinstance(node.value, ast.Name) and node.value.id in ("cls", "s", "self"):
            if node.attr in class_consts:
                return list(class_consts[node.attr])
        return None

    if isinstance(node, ast.Call):
        # Handle list(...), tuple(...), sorted(...), x.keys()
        if isinstance(node.func, ast.Name) and node.func.id in ("list", "tuple", "sorted"):
            if len(node.args) == 1:
                return _eval_string_list(node.args[0], local_lists, class_consts, module_consts)
        if isinstance(node.func, ast.Attribute) and node.func.attr == "keys" and not node.args:
            return _eval_string_list(node.func.value, local_lists, class_consts, module_consts)
        return None

    return None


def _collect_simple_consts(stmts: List[ast.stmt]) -> Dict[str, List[str]]:
    """Collect simple module-level or class-level string lists and dict key lists."""
    consts: Dict[str, List[str]] = {}
    for stmt in stmts:
        target_name: Optional[str] = None
        value: Optional[ast.AST] = None
        if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name):
            target_name = stmt.targets[0].id
            value = stmt.value
        elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name) and stmt.value is not None:
            target_name = stmt.target.id
            value = stmt.value
        if not target_name or value is None:
            continue
        if isinstance(value, (ast.List, ast.Tuple)):
            items = [_str_const(e) for e in value.elts]
            if all(i is not None for i in items):
                consts[target_name] = [i for i in items if i is not None]
        elif isinstance(value, ast.Dict):
            keys = [_str_const(k) for k in value.keys if k is not None]
            if len(keys) == len(value.keys) and all(k is not None for k in keys):
                consts[target_name] = [k for k in keys if k is not None]
    return consts


def _extract_v1_enum(
    spec_node: ast.AST,
    local_lists: Dict[str, Optional[List[str]]],
    class_consts: Dict[str, List[str]],
    module_consts: Dict[str, List[str]],
) -> Optional[List[str]]:
    """In ComfyUI V1 INPUT_TYPES, an enum spec is ([opt1, opt2, ...], ...) where elt 0 is a list of strings."""
    if not isinstance(spec_node, (ast.Tuple, ast.List)) or not spec_node.elts:
        return None
    first = spec_node.elts[0]
    # A plain string like ("IMAGE",) is a ComfyUI type name, not an enum list.
    if _str_const(first) is not None:
        return None
    return _eval_string_list(first, local_lists, class_consts, module_consts)


def _merge_v1_section(
    dict_node: ast.Dict,
    target_keys: Set[str],
    enums: Dict[str, List[str]],
    local_dicts: Dict[str, Dict[str, ast.AST]],
    local_lists: Dict[str, Optional[List[str]]],
    class_consts: Dict[str, List[str]],
    module_consts: Dict[str, List[str]],
) -> None:
    for k_node, v_node in zip(dict_node.keys, dict_node.values):
        if k_node is None:
            # Dict unpacking {**other, ...}
            if isinstance(v_node, ast.Name) and v_node.id in local_dicts:
                for sub_k, sub_v in local_dicts[v_node.id].items():
                    target_keys.add(sub_k)
                    enum_vals = _extract_v1_enum(sub_v, local_lists, class_consts, module_consts)
                    if enum_vals is not None:
                        enums[sub_k] = enum_vals
            continue
        key = _str_const(k_node)
        if key is None:
            continue
        target_keys.add(key)
        enum_vals = _extract_v1_enum(v_node, local_lists, class_consts, module_consts)
        if enum_vals is not None:
            enums[key] = enum_vals


def _extract_v1_input_types(
    cls_node: ast.ClassDef,
    module_consts: Dict[str, List[str]],
) -> Optional[Dict[str, Any]]:
    """Extract {required: set, optional: set, enums: dict} from a V1 INPUT_TYPES method."""
    fn_node: Optional[ast.FunctionDef] = None
    for item in cls_node.body:
        if isinstance(item, ast.FunctionDef) and item.name == "INPUT_TYPES":
            fn_node = item
            break
    if fn_node is None:
        return None

    class_consts = _collect_simple_consts(cls_node.body)
    required: Set[str] = set()
    optional: Set[str] = set()
    enums: Dict[str, List[str]] = {}

    local_lists: Dict[str, Optional[List[str]]] = {}
    local_dicts: Dict[str, Dict[str, ast.AST]] = {}
    section_vars: Dict[str, Tuple[Set[str], Set[str]]] = {}
    found_schema = False

    def ingest_top_dict(d: ast.Dict) -> None:
        nonlocal found_schema
        for k_node, v_node in zip(d.keys, d.values):
            sec = _str_const(k_node) if k_node is not None else None
            if sec not in ("required", "optional"):
                continue
            found_schema = True
            target = required if sec == "required" else optional
            if isinstance(v_node, ast.Dict):
                _merge_v1_section(
                    v_node, target, enums, local_dicts, local_lists, class_consts, module_consts
                )
            elif isinstance(v_node, ast.Name) and v_node.id in local_dicts:
                for sub_k, sub_v in local_dicts[v_node.id].items():
                    target.add(sub_k)
                    enum_vals = _extract_v1_enum(sub_v, local_lists, class_consts, module_consts)
                    if enum_vals is not None:
                        enums[sub_k] = enum_vals

    def walk_stmts(stmts: List[ast.stmt]) -> None:
        nonlocal found_schema
        for stmt in stmts:
            if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name) and stmt.value is not None:
                stmt = ast.Assign(targets=[stmt.target], value=stmt.value)
            if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1:
                tgt = stmt.targets[0]
                if isinstance(tgt, ast.Name):
                    # Check if assigning a string list
                    slist = _eval_string_list(stmt.value, local_lists, class_consts, module_consts)
                    if slist is not None:
                        local_lists[tgt.id] = slist
                    elif isinstance(stmt.value, ast.Dict):
                        # Could be either a top-level {"required": ..., "optional": ...} or a section dict
                        top_keys = {_str_const(k) for k in stmt.value.keys if k is not None}
                        if top_keys & {"required", "optional", "hidden"}:
                            section_vars[tgt.id] = (required, optional)
                            ingest_top_dict(stmt.value)
                        else:
                            entry_map: Dict[str, ast.AST] = {}
                            for k_n, v_n in zip(stmt.value.keys, stmt.value.values):
                                ks = _str_const(k_n) if k_n is not None else None
                                if ks is not None:
                                    entry_map[ks] = v_n
                            local_dicts[tgt.id] = entry_map
                    else:
                        local_lists[tgt.id] = None
                elif isinstance(tgt, ast.Subscript):
                    # d["required"] = {...} or d["required"]["key"] = (...)
                    if (
                        isinstance(tgt.value, ast.Name)
                        and tgt.value.id in section_vars
                        and _str_const(tgt.slice) in ("required", "optional")
                    ):
                        sec = _str_const(tgt.slice)
                        found_schema = True
                        target = required if sec == "required" else optional
                        if isinstance(stmt.value, ast.Dict):
                            _merge_v1_section(
                                stmt.value,
                                target,
                                enums,
                                local_dicts,
                                local_lists,
                                class_consts,
                                module_consts,
                            )
                    elif (
                        isinstance(tgt.value, ast.Subscript)
                        and isinstance(tgt.value.value, ast.Name)
                        and tgt.value.value.id in section_vars
                        and _str_const(tgt.value.slice) in ("required", "optional")
                    ):
                        sec = _str_const(tgt.value.slice)
                        key = _str_const(tgt.slice)
                        if key is not None:
                            found_schema = True
                            target = required if sec == "required" else optional
                            target.add(key)
                            enum_vals = _extract_v1_enum(
                                stmt.value, local_lists, class_consts, module_consts
                            )
                            if enum_vals is not None:
                                enums[key] = enum_vals
                    elif isinstance(tgt.value, ast.Name) and tgt.value.id in local_dicts:
                        key = _str_const(tgt.slice)
                        if key is not None:
                            local_dicts[tgt.value.id][key] = stmt.value
            elif isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
                call = stmt.value
                if isinstance(call.func, ast.Attribute) and isinstance(call.func.value, ast.Name):
                    vname = call.func.value.id
                    if vname in local_lists and local_lists[vname] is not None:
                        if call.func.attr == "append" and len(call.args) == 1:
                            s = _str_const(call.args[0])
                            if s is not None:
                                local_lists[vname].append(s)
                            else:
                                local_lists[vname] = None
                        elif call.func.attr == "extend" and len(call.args) == 1:
                            ext = _eval_string_list(
                                call.args[0], local_lists, class_consts, module_consts
                            )
                            if ext is not None:
                                local_lists[vname].extend(ext)
                            else:
                                local_lists[vname] = None
            elif isinstance(stmt, ast.Return) and stmt.value is not None:
                if isinstance(stmt.value, ast.Dict):
                    ingest_top_dict(stmt.value)
            elif isinstance(stmt, ast.If):
                walk_stmts(stmt.body)
                walk_stmts(stmt.orelse)
            elif isinstance(stmt, (ast.For, ast.With)):
                walk_stmts(stmt.body)
            elif isinstance(stmt, ast.Try):
                walk_stmts(stmt.body)
                for h in stmt.handlers:
                    walk_stmts(h.body)
                walk_stmts(stmt.orelse)
                walk_stmts(stmt.finalbody)

    walk_stmts(fn_node.body)
    if not found_schema:
        return None
    return {"required": required, "optional": optional, "enums": enums, "api": "v1"}


def _is_schema_call(node: ast.AST) -> bool:
    if not isinstance(node, ast.Call):
        return False
    if isinstance(node.func, ast.Name) and node.func.id == "Schema":
        return True
    if isinstance(node.func, ast.Attribute) and node.func.attr == "Schema":
        return True
    return False


def _parse_v3_input_call(
    call: ast.Call,
    local_lists: Dict[str, Optional[List[str]]],
    class_consts: Dict[str, List[str]],
    module_consts: Dict[str, List[str]],
) -> Optional[Tuple[str, bool, Optional[List[str]]]]:
    """Parse an io.<Type>.Input(...) call -> (input_id, is_optional, static_enums)."""
    is_input = (
        (isinstance(call.func, ast.Attribute) and call.func.attr == "Input")
        or (isinstance(call.func, ast.Name) and call.func.id.endswith("Input"))
    )
    if not is_input:
        return None

    kw_map = {kw.arg: kw.value for kw in call.keywords if kw.arg is not None}
    key: Optional[str] = None
    if "id" in kw_map:
        key = _str_const(kw_map["id"])
    elif call.args:
        key = _str_const(call.args[0])
    if not key:
        return None

    is_optional = False
    if "optional" in kw_map:
        b = _bool_const(kw_map["optional"])
        if b is True:
            is_optional = True

    enum_vals: Optional[List[str]] = None
    if "options" in kw_map:
        enum_vals = _eval_string_list(kw_map["options"], local_lists, class_consts, module_consts)
    elif len(call.args) >= 2:
        enum_vals = _eval_string_list(call.args[1], local_lists, class_consts, module_consts)

    return key, is_optional, enum_vals


def _extract_v3_define_schema(
    cls_node: ast.ClassDef,
    module_consts: Dict[str, List[str]],
) -> Optional[Tuple[str, Dict[str, Any]]]:
    """Extract (node_id, {required, optional, enums}) from a ComfyUI V3 define_schema method."""
    fn_node: Optional[ast.FunctionDef] = None
    for item in cls_node.body:
        if isinstance(item, ast.FunctionDef) and item.name == "define_schema":
            fn_node = item
            break
    if fn_node is None:
        return None

    class_consts = _collect_simple_consts(cls_node.body)
    local_lists: Dict[str, Optional[List[str]]] = {}
    local_input_exprs: Dict[str, List[ast.AST]] = {}
    schema_calls: List[ast.Call] = []

    def expand_list_expr(expr: ast.AST) -> List[ast.AST]:
        if isinstance(expr, (ast.List, ast.Tuple)):
            out: List[ast.AST] = []
            for elt in expr.elts:
                if isinstance(elt, ast.Starred):
                    out.extend(expand_list_expr(elt.value))
                else:
                    out.append(elt)
            return out
        if isinstance(expr, ast.BinOp) and isinstance(expr.op, ast.Add):
            return expand_list_expr(expr.left) + expand_list_expr(expr.right)
        if isinstance(expr, ast.Name) and expr.id in local_input_exprs:
            return list(local_input_exprs[expr.id])
        return []

    def walk_stmts(stmts: List[ast.stmt]) -> None:
        for stmt in stmts:
            if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name) and stmt.value is not None:
                stmt = ast.Assign(targets=[stmt.target], value=stmt.value)
            if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name):
                vname = stmt.targets[0].id
                slist = _eval_string_list(stmt.value, local_lists, class_consts, module_consts)
                if slist is not None:
                    local_lists[vname] = slist
                else:
                    local_lists[vname] = None
                if isinstance(stmt.value, (ast.List, ast.Tuple, ast.BinOp)):
                    local_input_exprs[vname] = expand_list_expr(stmt.value)
                elif _is_schema_call(stmt.value):
                    assert isinstance(stmt.value, ast.Call)
                    schema_calls.append(stmt.value)
            elif isinstance(stmt, ast.AugAssign) and isinstance(stmt.target, ast.Name) and isinstance(stmt.op, ast.Add):
                vname = stmt.target.id
                if vname in local_input_exprs:
                    local_input_exprs[vname].extend(expand_list_expr(stmt.value))
            elif isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
                call = stmt.value
                if isinstance(call.func, ast.Attribute) and isinstance(call.func.value, ast.Name):
                    vname = call.func.value.id
                    if vname in local_input_exprs:
                        if call.func.attr == "append" and len(call.args) == 1:
                            local_input_exprs[vname].append(call.args[0])
                        elif call.func.attr == "extend" and len(call.args) == 1:
                            local_input_exprs[vname].extend(expand_list_expr(call.args[0]))
            elif isinstance(stmt, ast.Return) and stmt.value is not None:
                if _is_schema_call(stmt.value):
                    assert isinstance(stmt.value, ast.Call)
                    schema_calls.append(stmt.value)
            elif isinstance(stmt, ast.If):
                walk_stmts(stmt.body)
                walk_stmts(stmt.orelse)
            elif isinstance(stmt, (ast.For, ast.With)):
                walk_stmts(stmt.body)
            elif isinstance(stmt, ast.Try):
                walk_stmts(stmt.body)
                for h in stmt.handlers:
                    walk_stmts(h.body)
                walk_stmts(stmt.orelse)
                walk_stmts(stmt.finalbody)

    walk_stmts(fn_node.body)
    if not schema_calls:
        return None

    schema_call = schema_calls[-1]
    kw_map = {kw.arg: kw.value for kw in schema_call.keywords if kw.arg is not None}

    node_id: Optional[str] = None
    if "node_id" in kw_map:
        node_id = _str_const(kw_map["node_id"])
    elif schema_call.args:
        node_id = _str_const(schema_call.args[0])
    if not node_id:
        node_id = cls_node.name

    required: Set[str] = set()
    optional: Set[str] = set()
    enums: Dict[str, List[str]] = {}

    inputs_expr = kw_map.get("inputs")
    if inputs_expr is not None:
        for item in expand_list_expr(inputs_expr):
            if isinstance(item, ast.Call):
                parsed = _parse_v3_input_call(item, local_lists, class_consts, module_consts)
                if parsed is None:
                    continue
                key, is_opt, enum_vals = parsed
                if is_opt:
                    optional.add(key)
                else:
                    required.add(key)
                if enum_vals is not None:
                    enums[key] = enum_vals

    return node_id, {"required": required, "optional": optional, "enums": enums, "api": "v3"}


def parse_comfyui_nodes(comfyui_repo_dir: Path) -> Tuple[Dict[str, Dict[str, Any]], int]:
    """Parse real ComfyUI nodes.py and comfy_extras/**/*.py via Python AST."""
    py_files: List[Path] = []
    nodes_py = comfyui_repo_dir / "nodes.py"
    if nodes_py.is_file():
        py_files.append(nodes_py)
    extras_dir = comfyui_repo_dir / "comfy_extras"
    if extras_dir.is_dir():
        for p in sorted(extras_dir.rglob("*.py")):
            if "__pycache__" not in p.parts:
                py_files.append(p)

    # Pass 1: parse files, collect classes, V1 mappings, and V3 schemas
    file_classes: Dict[Tuple[Path, str], Tuple[ast.ClassDef, Dict[str, List[str]]]] = {}
    global_classes: Dict[str, Tuple[ast.ClassDef, Dict[str, List[str]]]] = {}
    v1_mappings: List[Tuple[Path, str, str]] = []  # (file_path, node_name, class_name)
    v3_nodes: Dict[str, Dict[str, Any]] = {}
    parsed_files = 0

    for py_path in py_files:
        try:
            src = py_path.read_text(encoding="utf-8", errors="replace")
            tree = ast.parse(src, filename=str(py_path))
        except SyntaxError:
            continue
        parsed_files += 1
        module_consts = _collect_simple_consts(tree.body)

        for stmt in tree.body:
            if isinstance(stmt, ast.ClassDef):
                file_classes[(py_path, stmt.name)] = (stmt, module_consts)
                global_classes.setdefault(stmt.name, (stmt, module_consts))
                v3_res = _extract_v3_define_schema(stmt, module_consts)
                if v3_res is not None:
                    node_id, info = v3_res
                    info["source"] = str(py_path.relative_to(comfyui_repo_dir))
                    v3_nodes[node_id] = info
            elif isinstance(stmt, ast.Assign):
                for tgt in stmt.targets:
                    if isinstance(tgt, ast.Name) and tgt.id == "NODE_CLASS_MAPPINGS":
                        if isinstance(stmt.value, ast.Dict):
                            for k_n, v_n in zip(stmt.value.keys, stmt.value.values):
                                k = _str_const(k_n) if k_n is not None else None
                                if k and isinstance(v_n, ast.Name):
                                    v1_mappings.append((py_path, k, v_n.id))
                                elif k and isinstance(v_n, ast.Attribute):
                                    v1_mappings.append((py_path, k, v_n.attr))
                    elif (
                        isinstance(tgt, ast.Subscript)
                        and isinstance(tgt.value, ast.Name)
                        and tgt.value.id == "NODE_CLASS_MAPPINGS"
                    ):
                        k = _str_const(tgt.slice)
                        if k and isinstance(stmt.value, ast.Name):
                            v1_mappings.append((py_path, k, stmt.value.id))
                        elif k and isinstance(stmt.value, ast.Attribute):
                            v1_mappings.append((py_path, k, stmt.value.attr))
            elif isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
                call = stmt.value
                if (
                    isinstance(call.func, ast.Attribute)
                    and isinstance(call.func.value, ast.Name)
                    and call.func.value.id == "NODE_CLASS_MAPPINGS"
                    and call.func.attr == "update"
                    and len(call.args) == 1
                    and isinstance(call.args[0], ast.Dict)
                ):
                    for k_n, v_n in zip(call.args[0].keys, call.args[0].values):
                        k = _str_const(k_n) if k_n is not None else None
                        if k and isinstance(v_n, ast.Name):
                            v1_mappings.append((py_path, k, v_n.id))
                        elif k and isinstance(v_n, ast.Attribute):
                            v1_mappings.append((py_path, k, v_n.attr))

    def resolve_v1_class(
        py_path: Path, class_name: str, seen: Optional[Set[str]] = None
    ) -> Optional[Dict[str, Any]]:
        if seen is None:
            seen = set()
        if class_name in seen:
            return None
        seen.add(class_name)
        entry = file_classes.get((py_path, class_name)) or global_classes.get(class_name)
        if entry is None:
            return None
        cls_node, mod_consts = entry
        res = _extract_v1_input_types(cls_node, mod_consts)
        if res is not None:
            res["source"] = str(py_path.relative_to(comfyui_repo_dir))
            return res
        # Check base classes (inheritance)
        for base in cls_node.bases:
            bname = base.id if isinstance(base, ast.Name) else (base.attr if isinstance(base, ast.Attribute) else None)
            if bname:
                inherited = resolve_v1_class(py_path, bname, seen)
                if inherited is not None:
                    return inherited
        return None

    # Pass 2: assemble complete node registry (V1 + V3)
    registry: Dict[str, Dict[str, Any]] = {}

    for py_path, node_name, class_name in v1_mappings:
        resolved = resolve_v1_class(py_path, class_name)
        if resolved is not None:
            registry[node_name] = resolved
        elif class_name in v3_nodes:
            registry[node_name] = v3_nodes[class_name]

    # Overlay V3 schema nodes (modern ComfyUI comfy_extras use comfy_entrypoint + io.ComfyNode)
    for node_id, info in v3_nodes.items():
        if node_id not in registry or (
            not registry[node_id]["required"] and not registry[node_id]["optional"]
        ):
            registry[node_id] = info

    # Fallback: classes defining INPUT_TYPES directly without explicit static NODE_CLASS_MAPPINGS
    for (py_path, class_name), (cls_node, mod_consts) in file_classes.items():
        if class_name not in registry:
            res = _extract_v1_input_types(cls_node, mod_consts)
            if res is not None:
                res["source"] = str(py_path.relative_to(comfyui_repo_dir))
                registry[class_name] = res

    return registry, parsed_files


def validate_workflow_against_comfyui(
    wf_label: str,
    workflow: Dict[str, Any],
    node_registry: Dict[str, Dict[str, Any]],
) -> List[str]:
    """Return a list of validation errors (empty means 100% valid against real ComfyUI)."""
    errors: List[str] = []
    if not isinstance(workflow, dict) or not workflow:
        return [f"{wf_label}: workflow is empty or not a JSON object"]

    for node_id, node_obj in workflow.items():
        if not isinstance(node_obj, dict):
            errors.append(f"{wf_label} node {node_id}: not an object")
            continue
        class_type = node_obj.get("class_type")
        inputs = node_obj.get("inputs")
        if not isinstance(class_type, str) or not class_type:
            errors.append(f"{wf_label} node {node_id}: missing class_type")
            continue
        if not isinstance(inputs, dict):
            errors.append(f"{wf_label} node {node_id} ({class_type}): missing inputs dict")
            continue

        node_def = node_registry.get(class_type)
        if node_def is None:
            errors.append(f"{wf_label} node {node_id}: unknown ComfyUI class_type '{class_type}'")
            continue

        req_keys: Set[str] = node_def["required"]
        opt_keys: Set[str] = node_def["optional"]
        allowed_keys = req_keys | opt_keys
        enums: Dict[str, List[str]] = node_def.get("enums") or {}

        provided_keys = set(inputs.keys())
        missing = sorted(req_keys - provided_keys)
        unknown = sorted(provided_keys - allowed_keys)
        if missing:
            errors.append(
                f"{wf_label} node {node_id} ({class_type}): missing required inputs {missing}"
            )
        if unknown:
            errors.append(
                f"{wf_label} node {node_id} ({class_type}): unknown inputs {unknown} (allowed: {sorted(allowed_keys)})"
            )

        for k, val in inputs.items():
            # Link check: ["src_node_id", slot_index]
            if (
                isinstance(val, list)
                and len(val) == 2
                and isinstance(val[0], str)
                and isinstance(val[1], int)
            ):
                if val[0] not in workflow:
                    errors.append(
                        f"{wf_label} node {node_id} ({class_type}).{k}: links to missing node '{val[0]}'"
                    )
            elif isinstance(val, str) and k in enums:
                if val not in enums[k]:
                    errors.append(
                        f"{wf_label} node {node_id} ({class_type}).{k}: value '{val}' not in ComfyUI enum {enums[k]}"
                    )

    return errors


def main() -> int:
    if len(sys.argv) < 4:
        print(
            "Usage: test-local-models-live.py <osminiai_bin> <out_dir> <comfyui_repo_dir>",
            file=sys.stderr,
        )
        return 2

    bin_path = str(Path(sys.argv[1]).resolve())
    out_dir = Path(sys.argv[2]).resolve()
    comfyui_repo_dir = Path(sys.argv[3]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    temp_home = Path(tempfile.mkdtemp(prefix="osminiai-live-qa-"))
    port = pick_free_port()
    base_url = f"http://127.0.0.1:{port}"
    local_origin = {"Origin": base_url}
    log_path = out_dir / "live-server.log"

    results: List[Dict[str, Any]] = []
    meta: Dict[str, Any] = {
        "model_id": MODEL_ID,
        "pulled_tag": PULLED_TAG,
        "comfyui_repo_dir": str(comfyui_repo_dir),
    }
    failed = False

    def check(name: str, cond: bool, detail: str = "") -> bool:
        nonlocal failed
        ok = bool(cond)
        results.append({"check": name, "pass": ok, "detail": detail})
        tag = "[PASS]" if ok else "[FAIL]"
        print(f"{tag} {name}" + (f" - {detail}" if detail else ""), flush=True)
        if not ok:
            failed = True
        return ok

    env = dict(os.environ, OSMINIAI_FEED_BIND="127.0.0.1")
    with open(log_path, "w", encoding="utf-8") as log_file:
        srv = subprocess.Popen(
            [
                bin_path,
                "--home",
                str(temp_home),
                "--no-mini",
                "--no-update-check",
                "serve",
                "--bind",
                f"127.0.0.1:{port}",
            ],
            stdout=log_file,
            stderr=subprocess.STDOUT,
            env=env,
        )

    try:
        # Wait for osminiai /health
        ready = False
        for _ in range(60):
            try:
                status, _ = http_json(base_url, "/health", timeout=5.0)
                if status == 200:
                    ready = True
                    break
            except Exception:
                time.sleep(0.5)
        if not check("osminiai server starts and answers /health", ready, base_url):
            return 1

        # ===================================================================
        # Part A: Real Ollama end-to-end (install -> agent chat -> /api/ps)
        # ===================================================================
        try:
            tags_status, tags_body = http_json(OLLAMA_BASE, "/api/tags", timeout=10.0)
        except Exception as exc:
            tags_status, tags_body = 0, {"error": str(exc)}
        ollama_ok = check(
            "Ollama daemon is reachable on http://127.0.0.1:11434/api/tags",
            tags_status == 200 and isinstance(tags_body, dict),
            f"status={tags_status}",
        )

        if ollama_ok:
            inst_status, inst_body = http_json(
                base_url,
                "/api/local-models/install",
                method="POST",
                payload={"model_id": MODEL_ID, "approved": True},
                extra_headers=local_origin,
                timeout=30.0,
            )
            inst_job_status = inst_body.get("status") if isinstance(inst_body, dict) else ""
            pulled_ok = check(
                f"POST /api/local-models/install starts real Ollama pull for {MODEL_ID}",
                inst_status == 200
                and inst_job_status in ("starting", "downloading", "verifying", "installed"),
                f"http={inst_status} status={inst_job_status} msg={str(inst_body.get('message', ''))[:120] if isinstance(inst_body, dict) else inst_body}",
            )

            if pulled_ok:
                deadline = time.monotonic() + 240.0
                final_status = inst_job_status
                last_job: Dict[str, Any] = inst_body.get("job") or {}
                while final_status != "installed" and time.monotonic() < deadline:
                    time.sleep(2.0)
                    st_code, job = http_json(base_url, "/api/local-models/install/status", timeout=15.0)
                    if st_code == 200 and isinstance(job, dict):
                        last_job = job
                        final_status = str(job.get("status", ""))
                        if final_status in ("installed", "failed", "cancelled"):
                            break

                install_done = check(
                    f"GET /api/local-models/install/status reaches installed for {MODEL_ID}",
                    final_status == "installed",
                    f"status={final_status} phase={last_job.get('phase')} error={last_job.get('error')} msg={str(last_job.get('message', ''))[:120]}",
                )

                if install_done:
                    # Create local agent pointing at http://127.0.0.1:11434/v1 with qwen3.5:0.8b
                    ag_status, ag_body = http_json(
                        base_url,
                        "/api/agents",
                        method="POST",
                        payload={
                            "name": "CI Live Ollama Probe",
                            "system_prompt": "Reply with OK only.",
                            "base_url": OLLAMA_V1,
                            "model": PULLED_TAG,
                            "tool_mode": "off",
                            "private": True,
                            "use_local_router": False,
                            "read_workspace_chat": False,
                            "read_workspace_files": False,
                        },
                        extra_headers=local_origin,
                        timeout=15.0,
                    )
                    agent_id = ag_body.get("id") if isinstance(ag_body, dict) else None
                    agent_ok = check(
                        f"POST /api/agents creates local Ollama agent for {PULLED_TAG}",
                        ag_status == 200 and isinstance(agent_id, str) and len(agent_id) > 0,
                        f"status={ag_status} id={agent_id} body={str(ag_body)[:120]}",
                    )

                    if agent_ok and agent_id:
                        chat_status, chat_body = http_json(
                            base_url,
                            f"/api/agents/{agent_id}/chat",
                            method="POST",
                            payload={"message": "Reply with OK only."},
                            extra_headers=local_origin,
                            timeout=300.0,
                        )
                        chat_reply = (
                            str(chat_body.get("reply", "")) if isinstance(chat_body, dict) else ""
                        )
                        chat_ok = check(
                            "POST /api/agents/{id}/chat completes live inference against Ollama",
                            chat_status == 200 and isinstance(chat_body, dict) and "reply" in chat_body,
                            f"status={chat_status} reply={chat_reply.strip()[:80]!r}",
                        )

                        if chat_ok:
                            ps_status, ps_body = http_json(OLLAMA_BASE, "/api/ps", timeout=10.0)
                            now_utc = datetime.now(timezone.utc)
                            ps_models = (
                                ps_body.get("models")
                                if isinstance(ps_body, dict) and isinstance(ps_body.get("models"), list)
                                else []
                            )
                            matched = [
                                m
                                for m in ps_models
                                if isinstance(m, dict)
                                and (
                                    ollama_tag_matches(str(m.get("name", "")), PULLED_TAG)
                                    or ollama_tag_matches(str(m.get("model", "")), PULLED_TAG)
                                )
                            ]
                            meta["ollama_ps"] = ps_body
                            check(
                                f"GET /api/ps shows {PULLED_TAG} loaded in Ollama",
                                ps_status == 200 and len(matched) >= 1,
                                f"status={ps_status} loaded={[m.get('name') or m.get('model') for m in ps_models if isinstance(m, dict)]}",
                            )
                            if matched:
                                m0 = matched[0]
                                ctx_len = int(m0.get("context_length") or 0)
                                check(
                                    "Ollama /api/ps reports context_length >= 16384 (native /api/chat options.num_ctx worked)",
                                    ctx_len >= 16384,
                                    f"context_length={ctx_len}",
                                )
                                expires_raw = str(m0.get("expires_at") or "")
                                delta_sec: Optional[float] = None
                                parse_err = ""
                                if expires_raw:
                                    try:
                                        exp_dt = parse_rfc3339(expires_raw)
                                        delta_sec = (exp_dt - now_utc).total_seconds()
                                    except Exception as exc:
                                        parse_err = str(exc)
                                check(
                                    "Ollama /api/ps expires_at is between 2m and 8m from now (keep_alive='5m' worked)",
                                    delta_sec is not None and 120.0 <= delta_sec <= 480.0,
                                    f"expires_at={expires_raw} delta_sec={round(delta_sec, 1) if delta_sec is not None else None}"
                                    + (f" err={parse_err}" if parse_err else ""),
                                )

        # ===================================================================
        # Part B: Real ComfyUI node definition validation
        # ===================================================================
        comfy_exists = check(
            "ComfyUI repository contains nodes.py and comfy_extras/",
            (comfyui_repo_dir / "nodes.py").is_file()
            and (comfyui_repo_dir / "comfy_extras").is_dir(),
            str(comfyui_repo_dir),
        )
        wf_status, wf_body = http_json(base_url, "/api/local-models/workflows/sample", timeout=15.0)
        wf_ok = check(
            "GET /api/local-models/workflows/sample returns text_to_image and text_to_video workflows",
            wf_status == 200
            and isinstance(wf_body, dict)
            and isinstance(wf_body.get("text_to_image"), dict)
            and isinstance(wf_body.get("text_to_video"), dict)
            and "z_image_turbo_int8" in wf_body["text_to_image"]
            and "flux1_schnell_fp8" in wf_body["text_to_image"]
            and "wan21_1_3b_fp16" in wf_body["text_to_video"],
            f"status={wf_status} t2i={list((wf_body.get('text_to_image') or {}).keys()) if isinstance(wf_body, dict) else []} t2v={list((wf_body.get('text_to_video') or {}).keys()) if isinstance(wf_body, dict) else []}",
        )

        if comfy_exists and wf_ok:
            node_registry, parsed_files = parse_comfyui_nodes(comfyui_repo_dir)
            meta["comfyui_parsed_files"] = parsed_files
            meta["comfyui_parsed_nodes"] = len(node_registry)
            check(
                "Parsed ComfyUI AST node definitions from nodes.py and comfy_extras/",
                parsed_files > 0 and len(node_registry) > 50,
                f"files={parsed_files} nodes={len(node_registry)}",
            )

            validated_workflows: List[str] = []
            for category_name, workflows in wf_body.items():
                if not isinstance(workflows, dict):
                    continue
                for wf_name, wf_graph in workflows.items():
                    label = f"{category_name}.{wf_name}"
                    validated_workflows.append(label)
                    errs = validate_workflow_against_comfyui(label, wf_graph, node_registry)
                    node_types = sorted(
                        {
                            str(n.get("class_type", ""))
                            for n in wf_graph.values()
                            if isinstance(n, dict)
                        }
                    ) if isinstance(wf_graph, dict) else []
                    check(
                        f"Workflow {label} matches real ComfyUI node classes, required/optional inputs, and static enums",
                        len(errs) == 0,
                        f"nodes={node_types}" if not errs else "; ".join(errs),
                    )
            meta["validated_workflows"] = validated_workflows

    finally:
        srv.terminate()
        try:
            srv.wait(timeout=10)
        except subprocess.TimeoutExpired:
            srv.kill()
        report = {
            "pass": not failed,
            "meta": meta,
            "checks": results,
        }
        (out_dir / "live-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        shutil.rmtree(temp_home, ignore_errors=True)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
