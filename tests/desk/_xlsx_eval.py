"""Lightweight Excel formula evaluator and workbook inspector for desk checkers."""

from __future__ import annotations

import ast
import datetime as dt
import math
import operator
import re
from pathlib import Path
from typing import Any

import openpyxl
from openpyxl.utils import column_index_from_string, get_column_letter

CELL_REF_RE = re.compile(
    r"(?:'([^']+)'|([A-Za-z0-9_]+))!\$?([A-Za-z]{1,3})\$?(\d+)"
    r"(?::\$?([A-Za-z]{1,3})\$?(\d+))?"
    r"|\$?([A-Za-z]{1,3})\$?(\d+):\$?([A-Za-z]{1,3})\$?(\d+)"
    r"|\$?([A-Za-z]{1,3})\$?(\d+)(?![A-Za-z0-9_(])"
)


def _norm_num(val: Any) -> float:
    if val is None or val == "":
        return 0.0
    if isinstance(val, bool):
        return 1.0 if val else 0.0
    if isinstance(val, int | float):
        return float(val)
    text = str(val).strip().replace(",", "").replace("$", "")
    if text.endswith("%"):
        return float(text[:-1]) / 100.0
    try:
        return float(text)
    except ValueError:
        return 0.0


def _is_number(val: Any) -> bool:
    return isinstance(val, int | float) and not isinstance(val, bool)


def _parse_date(val: Any) -> dt.date | None:
    if isinstance(val, dt.datetime):
        return val.date()
    if isinstance(val, dt.date):
        return val
    if isinstance(val, str):
        text = val.strip()[:10]
        try:
            return dt.date.fromisoformat(text)
        except ValueError:
            return None
    return None


def _compare_prefixed(cell_val: Any, rhs: str, cmp_fn: Any) -> bool:
    try:
        return bool(cmp_fn(_norm_num(cell_val), float(rhs)))
    except ValueError:
        return bool(cmp_fn(str(cell_val or "").lower(), rhs.lower()))


def _matches_criteria(cell_val: Any, criteria: Any) -> bool:
    if isinstance(criteria, str):
        crit = criteria.strip()
        for prefix, cmp_fn in (
            ("<=", operator.le),
            (">=", operator.ge),
            ("<>", operator.ne),
            ("!=", operator.ne),
            ("<", operator.lt),
            (">", operator.gt),
            ("=", operator.eq),
        ):
            if crit.startswith(prefix):
                return _compare_prefixed(cell_val, crit[len(prefix) :].strip(), cmp_fn)
        return str(cell_val if cell_val is not None else "").strip().lower() == crit.lower()
    if _is_number(criteria) and _is_number(cell_val):
        return math.isclose(float(cell_val), float(criteria), abs_tol=1e-6)
    return cell_val == criteria


def _split_top_args(arg_str: str) -> list[str]:
    parts: list[str] = []
    cur: list[str] = []
    depth = 0
    in_quote: str | None = None
    for ch in arg_str:
        if in_quote:
            cur.append(ch)
            if ch == in_quote:
                in_quote = None
            continue
        if ch in ('"', "'"):
            in_quote = ch
            cur.append(ch)
        elif ch == "(":
            depth += 1
            cur.append(ch)
        elif ch == ")":
            depth -= 1
            cur.append(ch)
        elif ch == "," and depth == 0:
            parts.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    if cur or arg_str.strip():
        parts.append("".join(cur).strip())
    return parts


class WorkbookView:
    """Wraps an openpyxl workbook with both raw formula inspection and value evaluation."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.wb_formulas = openpyxl.load_workbook(path, data_only=False)
        self.wb_values = openpyxl.load_workbook(path, data_only=True)
        self._cache: dict[tuple[str, int, int], Any] = {}

    @property
    def sheet_names(self) -> list[str]:
        return list(self.wb_formulas.sheetnames)

    def raw(self, sheet: str, coord: str) -> Any:
        return self.wb_formulas[sheet][coord].value

    def formula(self, sheet: str, coord: str) -> str | None:
        raw_val = self.wb_formulas[sheet][coord].value
        if isinstance(raw_val, str) and raw_val.startswith("="):
            return raw_val
        return None

    def val(self, sheet: str, coord: str) -> Any:
        cell = self.wb_formulas[sheet][coord]
        return self.cell_val(sheet, cell.row, cell.column)

    def cell_val(self, sheet: str, row: int, col: int) -> Any:
        key = (sheet, row, col)
        if key in self._cache:
            return self._cache[key]
        raw_val = self.wb_formulas[sheet].cell(row=row, column=col).value
        if not (isinstance(raw_val, str) and raw_val.startswith("=")):
            self._cache[key] = raw_val
            return raw_val
        self._cache[key] = 0.0
        computed = self._eval_expr(sheet, raw_val[1:].strip())
        if computed is None:
            cached = self.wb_values[sheet].cell(row=row, column=col).value
            computed = cached
        self._cache[key] = computed
        return computed

    def range_vals(self, sheet: str, c1: str, r1: int, c2: str, r2: int) -> list[Any]:
        col1, col2 = column_index_from_string(c1), column_index_from_string(c2)
        out: list[Any] = []
        for r_idx in range(min(r1, r2), max(r1, r2) + 1):
            for c_idx in range(min(col1, col2), max(col1, col2) + 1):
                out.append(self.cell_val(sheet, r_idx, c_idx))
        return out

    def rows(self, sheet: str) -> list[list[Any]]:
        ws = self.wb_formulas[sheet]
        result: list[list[Any]] = []
        for r_idx in range(1, ws.max_row + 1):
            row_vals = [self.cell_val(sheet, r_idx, c_idx) for c_idx in range(1, ws.max_column + 1)]
            if any(v is not None and str(v).strip() != "" for v in row_vals):
                result.append(row_vals)
        return result

    def sheet_formulas(self, sheet: str) -> list[tuple[str, str]]:
        ws = self.wb_formulas[sheet]
        found: list[tuple[str, str]] = []
        for r_idx in range(1, ws.max_row + 1):
            for c_idx in range(1, ws.max_column + 1):
                raw_val = ws.cell(row=r_idx, column=c_idx).value
                if isinstance(raw_val, str) and raw_val.startswith("="):
                    coord = f"{get_column_letter(c_idx)}{r_idx}"
                    found.append((coord, raw_val))
        return found

    def _resolve_range(
        self, default_sheet: str, expr: str
    ) -> tuple[str, str, int, str, int] | None:
        cleaned = expr.strip()
        m = re.fullmatch(
            r"(?:(?:'([^']+)'|([A-Za-z0-9_]+))!)?"
            r"\$?([A-Za-z]{1,3})\$?(\d+):\$?([A-Za-z]{1,3})\$?(\d+)",
            cleaned,
        )
        if not m:
            return None
        target_sheet = m.group(1) or m.group(2) or default_sheet
        return target_sheet, m.group(3), int(m.group(4)), m.group(5), int(m.group(6))

    def _eval_arg_list(self, sheet: str, args: list[str]) -> list[Any]:
        vals: list[Any] = []
        for arg in args:
            rng = self._resolve_range(sheet, arg)
            if rng is not None:
                vals.extend(self.range_vals(*rng))
            else:
                vals.append(self._eval_expr(sheet, arg))
        return vals

    def _eval_func(self, sheet: str, name: str, arg_str: str) -> Any:
        fname = name.upper().removeprefix("_XLFN.")
        args = _split_top_args(arg_str)
        if fname in ("SUM", "AVERAGE", "MIN", "MAX", "COUNT", "COUNTA", "SUBTOTAL"):
            if fname == "SUBTOTAL" and len(args) >= 2:
                code = int(_norm_num(self._eval_expr(sheet, args[0]))) % 100
                args = args[1:]
                fname = {1: "AVERAGE", 2: "COUNT", 3: "COUNTA", 4: "MAX", 5: "MIN"}.get(code, "SUM")
            items = self._eval_arg_list(sheet, args)
            return _agg_func(fname, items)
        if fname in ("ROUND", "ABS", "PMT", "DATE"):
            evaled = [self._eval_expr(sheet, a) for a in args]
            return _math_func(fname, evaled)
        if fname in ("IF", "AND", "OR", "IFERROR"):
            return self._eval_logic_func(sheet, fname, args)
        if fname in ("SUMIF", "COUNTIF", "AVERAGEIF", "SUMIFS", "COUNTIFS"):
            return self._eval_cond_agg(sheet, fname, args)
        if fname in ("VLOOKUP", "INDEX", "MATCH", "XLOOKUP"):
            return self._eval_lookup(sheet, fname, args)
        return None

    def _eval_logic_func(self, sheet: str, fname: str, args: list[str]) -> Any:
        if fname == "IF":
            cond = bool(self._eval_expr(sheet, args[0]))
            branch = args[1] if cond else (args[2] if len(args) > 2 else "0")
            return self._eval_expr(sheet, branch)
        if fname == "IFERROR":
            val = self._eval_expr(sheet, args[0])
            return self._eval_expr(sheet, args[1]) if val is None else val
        flags = [bool(self._eval_expr(sheet, a)) for a in args]
        return all(flags) if fname == "AND" else any(flags)

    def _eval_cond_agg(self, sheet: str, fname: str, args: list[str]) -> Any:
        if fname in ("COUNTIF", "SUMIF", "AVERAGEIF"):
            rng = self._resolve_range(sheet, args[0])
            if rng is None:
                return 0.0
            crit_vals = self.range_vals(*rng)
            crit = self._eval_expr(sheet, args[1])
            if fname == "COUNTIF":
                return sum(1 for v in crit_vals if _matches_criteria(v, crit))
            val_rng = self._resolve_range(sheet, args[2]) if len(args) > 2 else rng
            target_vals = self.range_vals(*val_rng) if val_rng else crit_vals
            matched = [
                _norm_num(tv)
                for cv, tv in zip(crit_vals, target_vals, strict=False)
                if _matches_criteria(cv, crit)
            ]
            if fname == "SUMIF":
                return sum(matched)
            return sum(matched) / len(matched) if matched else 0.0
        return self._eval_multi_cond(sheet, fname, args)

    def _eval_multi_cond(self, sheet: str, fname: str, args: list[str]) -> Any:
        if fname == "SUMIFS":
            sum_rng = self._resolve_range(sheet, args[0])
            if sum_rng is None:
                return 0.0
            sum_vals = self.range_vals(*sum_rng)
            pairs = list(zip(args[1::2], args[2::2], strict=False))
        else:
            sum_vals = []
            pairs = list(zip(args[0::2], args[1::2], strict=False))
        pair_data = []
        for rng_str, crit_str in pairs:
            rng = self._resolve_range(sheet, rng_str)
            if rng is None:
                return 0.0
            pair_data.append((self.range_vals(*rng), self._eval_expr(sheet, crit_str)))
        length = len(pair_data[0][0]) if pair_data else 0
        hits = [
            idx
            for idx in range(length)
            if all(_matches_criteria(vals[idx], crit) for vals, crit in pair_data)
        ]
        if fname == "COUNTIFS":
            return len(hits)
        return sum(_norm_num(sum_vals[idx]) for idx in hits)

    def _eval_lookup(self, sheet: str, fname: str, args: list[str]) -> Any:
        if fname == "MATCH":
            return self._eval_match(sheet, args)
        if fname == "INDEX":
            return self._eval_index(sheet, args)
        if fname == "VLOOKUP":
            return self._eval_vlookup(sheet, args)
        return self._eval_xlookup(sheet, args)

    def _eval_match(self, sheet: str, args: list[str]) -> int | None:
        needle = self._eval_expr(sheet, args[0])
        rng = self._resolve_range(sheet, args[1])
        vals = self.range_vals(*rng) if rng else []
        for idx, v in enumerate(vals, 1):
            if _matches_criteria(v, needle):
                return idx
        return None

    def _eval_index(self, sheet: str, args: list[str]) -> Any:
        rng = self._resolve_range(sheet, args[0])
        if rng is None:
            return None
        t_sheet, c1, r1, _c2, _r2 = rng
        row_off = int(_norm_num(self._eval_expr(sheet, args[1]))) - 1
        col_off = int(_norm_num(self._eval_expr(sheet, args[2]))) - 1 if len(args) > 2 else 0
        return self.cell_val(t_sheet, r1 + row_off, column_index_from_string(c1) + col_off)

    def _eval_vlookup(self, sheet: str, args: list[str]) -> Any:
        needle = self._eval_expr(sheet, args[0])
        rng = self._resolve_range(sheet, args[1])
        if rng is None:
            return None
        t_sheet, c1, r1, _c2, r2 = rng
        col_idx = int(_norm_num(self._eval_expr(sheet, args[2])))
        base_col = column_index_from_string(c1)
        for r_idx in range(r1, r2 + 1):
            if _matches_criteria(self.cell_val(t_sheet, r_idx, base_col), needle):
                return self.cell_val(t_sheet, r_idx, base_col + col_idx - 1)
        return None

    def _eval_xlookup(self, sheet: str, args: list[str]) -> Any:
        needle = self._eval_expr(sheet, args[0])
        look_rng = self._resolve_range(sheet, args[1])
        ret_rng = self._resolve_range(sheet, args[2])
        if look_rng is None or ret_rng is None:
            return None
        for lv, rv in zip(self.range_vals(*look_rng), self.range_vals(*ret_rng), strict=False):
            if _matches_criteria(lv, needle):
                return rv
        return None

    def _eval_expr(self, sheet: str, expr: str) -> Any:
        text = expr.strip()
        if not text:
            return 0.0
        if len(text) >= 2 and text[0] == '"' and text[-1] == '"':
            return text[1:-1]
        if text.upper() in ("TRUE", "FALSE"):
            return text.upper() == "TRUE"
        replaced = self._substitute_calls_and_refs(sheet, text)
        return _eval_python_arith(replaced)

    def _substitute_calls_and_refs(self, sheet: str, expr: str) -> str:
        tokens: dict[str, Any] = {}
        cur = self._collapse_functions(sheet, expr, tokens)

        def _str_repl(m: re.Match[str]) -> str:
            tok = f"__TOK{len(tokens)}__"
            tokens[tok] = m.group(1)
            return tok

        cur = re.sub(r'"([^"]*)"', _str_repl, cur)

        def _ref_repl(m: re.Match[str]) -> str:
            if m.group(3) and not m.group(5):
                target = m.group(1) or m.group(2) or sheet
                val = self.cell_val(target, int(m.group(4)), column_index_from_string(m.group(3)))
            elif m.group(11):
                word = m.group(0)
                if word.startswith("__TOK"):
                    return word
                val = self.cell_val(sheet, int(m.group(12)), column_index_from_string(m.group(11)))
            else:
                return m.group(0)
            tok = f"__TOK{len(tokens)}__"
            tokens[tok] = val
            return tok

        cur = CELL_REF_RE.sub(_ref_repl, cur)
        cur = re.sub(r"(\d+(?:\.\d+)?)%", r"(\1/100.0)", cur)
        cur = cur.replace("<>", "!=").replace("^", "**")
        cur = re.sub(r"(?<![<>!=])=(?![=])", "==", cur)
        for tok, val in tokens.items():
            cur = cur.replace(tok, _to_literal(val))
        return cur

    def _collapse_functions(self, sheet: str, expr: str, tokens: dict[str, Any]) -> str:
        call_start = re.compile(r"([A-Za-z_][A-Za-z0-9_.]*)\(")
        cur = expr
        while True:
            chosen = _find_innermost_call(cur, call_start)
            if chosen is None:
                break
            start, end, fname, inner = chosen
            tok = f"__TOK{len(tokens)}__"
            tokens[tok] = self._eval_func(sheet, fname, inner)
            cur = cur[:start] + tok + cur[end:]
        return cur


def _find_innermost_call(cur: str, call_start: re.Pattern[str]) -> tuple[int, int, str, str] | None:
    best: tuple[int, int, str, str] | None = None
    for match in call_start.finditer(cur):
        fname = match.group(1)
        if fname.startswith("__TOK"):
            continue
        end = _matching_close_paren(cur, match.end() - 1)
        if end < 0:
            continue
        inner = cur[match.end() : end - 1]
        best = (match.start(), end, fname, inner)
    return best


def _matching_close_paren(text: str, open_idx: int) -> int:
    depth = 0
    in_quote: str | None = None
    for idx in range(open_idx, len(text)):
        ch = text[idx]
        if in_quote:
            if ch == in_quote:
                in_quote = None
            continue
        if ch in ('"', "'"):
            in_quote = ch
        elif ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return idx + 1
    return -1


def _to_literal(val: Any) -> str:
    d_val = _parse_date(val)
    if d_val is not None:
        return repr(d_val.toordinal())
    if val is None:
        return "0.0"
    if isinstance(val, bool):
        return "True" if val else "False"
    if isinstance(val, int | float):
        return repr(float(val))
    return repr(str(val))


def _agg_func(fname: str, items: list[Any]) -> float | int:
    nums = [float(v) for v in items if isinstance(v, int | float) and not isinstance(v, bool)]
    if fname == "SUM":
        return sum(nums)
    if fname == "AVERAGE":
        return sum(nums) / len(nums) if nums else 0.0
    if fname == "MIN":
        return min(nums) if nums else 0.0
    if fname == "MAX":
        return max(nums) if nums else 0.0
    if fname == "COUNT":
        return len(nums)
    return sum(1 for v in items if v is not None and str(v).strip() != "")


def _math_func(fname: str, evaled: list[Any]) -> Any:
    if fname == "ROUND":
        digits = int(_norm_num(evaled[1])) if len(evaled) > 1 else 0
        return round(_norm_num(evaled[0]), digits)
    if fname == "ABS":
        return abs(_norm_num(evaled[0]))
    if fname == "DATE":
        return dt.date(
            int(_norm_num(evaled[0])), int(_norm_num(evaled[1])), int(_norm_num(evaled[2]))
        )
    rate = _norm_num(evaled[0])
    nper = _norm_num(evaled[1])
    pv = _norm_num(evaled[2])
    if math.isclose(rate, 0.0):
        return -pv / nper
    return -pv * (rate * (1.0 + rate) ** nper) / ((1.0 + rate) ** nper - 1.0)


def _eval_python_arith(expr: str) -> Any:
    try:
        tree = ast.parse(expr, mode="eval")
    except SyntaxError:
        return None
    return _eval_ast(tree.body)


def _eval_binop(node: ast.BinOp) -> Any:
    left, right = _eval_ast(node.left), _eval_ast(node.right)
    if isinstance(node.op, ast.Add) and (isinstance(left, str) or isinstance(right, str)):
        return f"{left}{right}"
    lnum, rnum = _norm_num(left), _norm_num(right)
    ops = {
        ast.Add: operator.add,
        ast.Sub: operator.sub,
        ast.Mult: operator.mul,
        ast.Div: operator.truediv,
        ast.Pow: operator.pow,
    }
    op_fn = ops.get(type(node.op))
    return op_fn(lnum, rnum) if op_fn else None


def _eval_compare(node: ast.Compare) -> bool:
    left, right = _eval_ast(node.left), _eval_ast(node.comparators[0])
    cmp_ops = {
        ast.Eq: operator.eq,
        ast.NotEq: operator.ne,
        ast.Lt: operator.lt,
        ast.LtE: operator.le,
        ast.Gt: operator.gt,
        ast.GtE: operator.ge,
    }
    cmp_fn = cmp_ops.get(type(node.ops[0]))
    if isinstance(left, str) and isinstance(right, str):
        return bool(cmp_fn(left.lower(), right.lower())) if cmp_fn else False
    return bool(cmp_fn(_norm_num(left), _norm_num(right))) if cmp_fn else False


def _eval_ast(node: ast.AST) -> Any:
    if isinstance(node, ast.Constant):
        return node.value
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub | ast.UAdd):
        operand = _norm_num(_eval_ast(node.operand))
        return -operand if isinstance(node.op, ast.USub) else operand
    if isinstance(node, ast.BinOp):
        return _eval_binop(node)
    if isinstance(node, ast.Compare) and len(node.ops) == 1:
        return _eval_compare(node)
    return None
