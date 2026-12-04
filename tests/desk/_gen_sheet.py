"""Fixture generator for the 15 spreadsheet desk tasks (``tests/desk/sheet/NN_slug/``).

Each task gets ``request.md``, its input files and ``reference/`` (the stored correct output).
openpyxl cannot compute formulas, so ``_save`` patches the cached values of the reference
workbooks in afterwards: a reference then opens with both its formulas and its values, as one
saved by a spreadsheet program does. Fixed data only; nothing here is random or time based.
"""

from __future__ import annotations

import csv
import datetime as dt
import re
import zipfile
from pathlib import Path
from typing import Any

import openpyxl
from openpyxl.chart import BarChart, Reference
from openpyxl.formatting.rule import FormulaRule
from openpyxl.styles import Font, PatternFill

Cached = dict[tuple[str, str], Any]
HEAD_FONT = Font(bold=True)
YELLOW = PatternFill(start_color="FFFF00", end_color="FFFF00", fill_type="solid")
BLUE = PatternFill(start_color="1F4E78", end_color="1F4E78", fill_type="solid")


def _put(ws: Any, cached: Cached, coord: str, formula: str, value: Any) -> None:
    """Write ``formula`` into ``coord`` and remember the value to cache for it."""
    ws[coord] = formula
    cached[(ws.title, coord)] = value


def _save(wb: openpyxl.Workbook, path: Path, cached: Cached | None = None) -> None:
    """Save ``wb`` and write the cached formula values into the file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    wb.save(path)
    if not cached:
        return
    names = {f"xl/worksheets/sheet{i}.xml": ws.title for i, ws in enumerate(wb.worksheets, 1)}
    pattern = re.compile(r'<c r="([A-Z]+[0-9]+)"([^>]*)><f>(.*?)</f><v></v></c>')
    with zipfile.ZipFile(path) as src:
        items = [(info, src.read(info.filename)) for info in src.infolist()]
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as out:  # noqa: PLR1702
        for info, data in items:
            title = names.get(info.filename)
            if title is not None:

                def repl(m: re.Match[str], title: str = title) -> str:
                    val = cached.get((title, m.group(1)))
                    if val is None:
                        return m.group(0)
                    attrs = m.group(2)
                    if isinstance(val, str):
                        text = val.replace("&", "&amp;").replace("<", "&lt;")
                        return f'<c r="{m.group(1)}"{attrs} t="str"><f>{m.group(3)}</f><v>{text}</v></c>'
                    return f'<c r="{m.group(1)}"{attrs}><f>{m.group(3)}</f><v>{val!r}</v></c>'

                data = pattern.sub(repl, data.decode("utf-8")).encode("utf-8")
            out.writestr(info, data)


def _header(ws: Any, labels: list[str]) -> None:
    ws.append(labels)
    for cell in ws[1]:
        cell.font = HEAD_FONT


def _request(tdir: Path, text: str) -> None:
    tdir.mkdir(parents=True, exist_ok=True)
    (tdir / "request.md").write_text(text.strip() + "\n", encoding="utf-8")


def _write_csv(path: Path, rows: list[list[Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        csv.writer(handle).writerows(rows)


# --- 01 ---------------------------------------------------------------------------------------

SALES = [
    ("North", "Rep A", "Widget", 40, 12.5),
    ("North", "Rep A", "Gadget", 15, 40.0),
    ("North", "Rep B", "Widget", 22, 12.5),
    ("South", "Rep C", "Gadget", 30, 40.0),
    ("South", "Rep C", "Widget", 55, 12.5),
    ("South", "Rep D", "Gizmo", 10, 99.0),
    ("East", "Rep E", "Gizmo", 8, 99.0),
    ("East", "Rep E", "Widget", 60, 12.5),
    ("East", "Rep F", "Gadget", 18, 40.0),
    ("West", "Rep G", "Widget", 35, 12.5),
    ("West", "Rep G", "Gizmo", 12, 99.0),
    ("West", "Rep H", "Gadget", 25, 40.0),
]


def gen_01(base: Path) -> None:
    tdir = base / "sheet" / "01_sales_totals_by_region"
    _request(
        tdir,
        "Open `sales.xlsx`. On the Sales sheet add a Revenue column (units times unit price) "
        "using a formula in every row, and a Total line at the bottom that adds the revenue up. "
        "Then add a second sheet called Regional Totals with one row per region and its revenue "
        "worked out with a formula, plus a grand total. Save it as `sales_totals.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Sales"
    _header(ws, ["Region", "Rep", "Product", "Units", "Unit Price"])
    for row in SALES:
        ws.append(list(row))
    _save(wb, tdir / "sales.xlsx")
    cached: Cached = {}
    ws["F1"] = "Revenue"
    ws["F1"].font = HEAD_FONT
    total = 0.0
    for i, row in enumerate(SALES, 2):
        rev = row[3] * row[4]
        total += rev
        _put(ws, cached, f"F{i}", f"=D{i}*E{i}", rev)
    last = len(SALES) + 1
    ws[f"A{last + 1}"] = "Total"
    _put(ws, cached, f"F{last + 1}", f"=SUM(F2:F{last})", total)
    rt = wb.create_sheet("Regional Totals")
    _header(rt, ["Region", "Revenue"])
    regions = ["North", "South", "East", "West"]
    for i, region in enumerate(regions, 2):
        rt[f"A{i}"] = region
        rev = sum(r[3] * r[4] for r in SALES if r[0] == region)
        _put(rt, cached, f"B{i}", f"=SUMIF(Sales!A2:A{last},A{i},Sales!F2:F{last})", rev)
    rt["A6"] = "Grand Total"
    _put(rt, cached, "B6", "=SUM(B2:B5)", total)
    _save(wb, tdir / "reference" / "sales_totals.xlsx", cached)


# --- 02 ---------------------------------------------------------------------------------------

CLEAN_IN = [
    ["id", "name", "signup_date", "amount"],
    ["1001", "  Alice Brown ", "2026-03-04", "$1,200.50"],
    ["1002", "Bob  Stone", "March 5, 2026", " 340 "],
    ["1003", "Carla Diaz", "2026/03/06", "75.25"],
    ["1001", "Alice Brown", "2026-03-04", "$1,200.50"],
    ["1004", " Dev Patel", "07 Mar 2026", "$2,000"],
    ["1005", "Elena  Rossi ", "2026-03-08", "19.9 "],
    ["1002", "Bob Stone", "March 5, 2026", "340"],
    ["1006", "Farid Khan", "9 March 2026", "1,050.00"],
    ["1007", "Grace  Lee", "2026/03/10", "$88"],
    ["1003", " Carla Diaz", "2026/03/06", "75.25"],
]
CLEAN_OUT = [
    ["id", "name", "signup_date", "amount"],
    ["1001", "Alice Brown", "2026-03-04", "1200.50"],
    ["1002", "Bob Stone", "2026-03-05", "340"],
    ["1003", "Carla Diaz", "2026-03-06", "75.25"],
    ["1004", "Dev Patel", "2026-03-07", "2000"],
    ["1005", "Elena Rossi", "2026-03-08", "19.9"],
    ["1006", "Farid Khan", "2026-03-09", "1050.00"],
    ["1007", "Grace Lee", "2026-03-10", "88"],
]


def gen_02(base: Path) -> None:
    tdir = base / "sheet" / "02_clean_csv_export"
    _request(
        tdir,
        "The file `export.csv` came out of the old system in a mess. Please clean it: make every "
        "signup date look like 2026-03-04, turn the amounts into plain numbers without dollar "
        "signs or commas, remove extra spaces in the names, and delete the duplicate customers "
        "so each id appears once. Save the result as `clean_export.csv`.",
    )
    _write_csv(tdir / "export.csv", CLEAN_IN)
    _write_csv(tdir / "reference" / "clean_export.csv", CLEAN_OUT)


# --- 03 ---------------------------------------------------------------------------------------

BUDGET = [
    ("Salaries", 52000, 52000, 53000, 53000),
    ("Rent", 9000, 9000, 9000, 9000),
    ("Marketing", 4000, 6500, 3000, 8000),
    ("Software", 2500, 2500, 2700, 2700),
    ("Travel", 1800, 2400, 3100, 1500),
]


def gen_03(base: Path) -> None:
    tdir = base / "sheet" / "03_budget_with_chart"
    _request(
        tdir,
        "In `budget.xlsx` add a Total column that adds up the four quarters for each category "
        "and a Total row at the bottom, both with formulas. Then put a bar chart on the sheet "
        "that compares the yearly total of each category. Save it as `budget_with_chart.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Budget"
    _header(ws, ["Category", "Q1", "Q2", "Q3", "Q4"])
    for row in BUDGET:
        ws.append(list(row))
    _save(wb, tdir / "budget.xlsx")
    cached: Cached = {}
    ws["F1"] = "Total"
    ws["F1"].font = HEAD_FONT
    grand = 0
    for i, row in enumerate(BUDGET, 2):
        _put(ws, cached, f"F{i}", f"=SUM(B{i}:E{i})", sum(row[1:]))
        grand += sum(row[1:])
    ws["A7"] = "Total"
    for j, col in enumerate("BCDEF", 1):
        val = sum(r[j] for r in BUDGET) if col != "F" else grand
        _put(ws, cached, f"{col}7", f"=SUM({col}2:{col}6)", val)
    chart = BarChart()
    chart.title = "Yearly total by category"
    chart.add_data(Reference(ws, min_col=6, min_row=1, max_row=6), titles_from_data=True)
    chart.set_categories(Reference(ws, min_col=1, min_row=2, max_row=6))
    ws.add_chart(chart, "H2")
    _save(wb, tdir / "reference" / "budget_with_chart.xlsx", cached)


# --- 04 ---------------------------------------------------------------------------------------

ORDERS = [
    (dt.datetime(2026, 1, 5), "Customer 1", 120.0),
    (dt.datetime(2026, 2, 2), "Customer 2", 80.0),
    (dt.datetime(2026, 1, 19), "Customer 3", 455.5),
    (dt.datetime(2026, 3, 3), "Customer 1", 60.0),
    (dt.datetime(2026, 2, 11), "Customer 4", 310.0),
    (dt.datetime(2026, 3, 14), "Customer 5", 99.0),
    (dt.datetime(2026, 1, 28), "Customer 2", 15.75),
    (dt.datetime(2026, 2, 25), "Customer 3", 205.0),
    (dt.datetime(2026, 3, 30), "Customer 4", 130.0),
    (dt.datetime(2026, 1, 31), "Customer 6", 72.0),
    (dt.datetime(2026, 3, 9), "Customer 6", 410.0),
    (dt.datetime(2026, 2, 17), "Customer 5", 48.25),
]
MONTHS = {1: "January", 2: "February", 3: "March"}


def gen_04(base: Path) -> None:
    tdir = base / "sheet" / "04_split_by_month"
    _request(
        tdir,
        "`orders.xlsx` has every order of the first quarter on one sheet. Split it into one "
        "sheet per month, named January, February and March, each with the same header row and "
        "only that month's orders in date order. Save the new workbook as `orders_by_month.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Orders"
    _header(ws, ["Date", "Customer", "Amount"])
    for row in ORDERS:
        ws.append(list(row))
        ws.cell(row=ws.max_row, column=1).number_format = "yyyy-mm-dd"
    _save(wb, tdir / "orders.xlsx")
    out = openpyxl.Workbook()
    out.remove(out.active)
    for num, name in MONTHS.items():
        sheet = out.create_sheet(name)
        _header(sheet, ["Date", "Customer", "Amount"])
        for row in sorted(r for r in ORDERS if r[0].month == num):
            sheet.append(list(row))
            sheet.cell(row=sheet.max_row, column=1).number_format = "yyyy-mm-dd"
    _save(out, tdir / "reference" / "orders_by_month.xlsx")


# --- 05 ---------------------------------------------------------------------------------------

TXNS = [
    ("Office", "Paper", 45.0),
    ("Travel", "Train ticket", 120.0),
    ("Software", "Licence", 300.0),
    ("Office", "Toner", 85.5),
    ("Travel", "Hotel", 410.0),
    ("Meals", "Team lunch", 96.0),
    ("Software", "Hosting", 59.0),
    ("Office", "Chairs", 640.0),
    ("Meals", "Client dinner", 154.0),
    ("Travel", "Taxi", 32.5),
    ("Software", "Support plan", 120.0),
    ("Meals", "Coffee", 18.0),
    ("Office", "Pens", 12.0),
]
CATS = ["Office", "Travel", "Software", "Meals"]


def gen_05(base: Path) -> None:
    tdir = base / "sheet" / "05_category_summary"
    _request(
        tdir,
        "`transactions.xlsx` lists the purchases. Add a sheet called Summary that shows, for "
        "each category, how many purchases there were, the total spent and the average, worked "
        "out with SUMIF and COUNTIF formulas so it updates. Keep the Data sheet as it is and "
        "save the workbook as `transactions_summary.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Data"
    _header(ws, ["Category", "Item", "Amount"])
    for row in TXNS:
        ws.append(list(row))
    _save(wb, tdir / "transactions.xlsx")
    cached: Cached = {}
    sm = wb.create_sheet("Summary")
    _header(sm, ["Category", "Count", "Total", "Average"])
    last = len(TXNS) + 1
    for i, cat in enumerate(CATS, 2):
        amts = [r[2] for r in TXNS if r[0] == cat]
        sm[f"A{i}"] = cat
        _put(sm, cached, f"B{i}", f"=COUNTIF(Data!A2:A{last},A{i})", len(amts))
        _put(sm, cached, f"C{i}", f"=SUMIF(Data!A2:A{last},A{i},Data!C2:C{last})", sum(amts))
        _put(sm, cached, f"D{i}", f"=C{i}/B{i}", sum(amts) / len(amts))
    _save(wb, tdir / "reference" / "transactions_summary.xlsx", cached)


# --- 06 ---------------------------------------------------------------------------------------

CUSTOMERS = [
    ("C01", "Northwind Trading", "North"),
    ("C02", "Harbour Supplies", "South"),
    ("C03", "Example Ltd", "East"),
    ("C04", "Maple Stores", "West"),
    ("C05", "Birch Foods", "North"),
]
ORDERS6 = [
    ("A-1001", "C03", 250.0),
    ("A-1002", "C01", 99.5),
    ("A-1003", "C05", 1200.0),
    ("A-1004", "C09", 45.0),
    ("A-1005", "C02", 310.0),
    ("A-1006", "C04", 87.25),
    ("A-1007", "C03", 640.0),
    ("A-1008", "C01", 15.0),
]


def gen_06(base: Path) -> None:
    tdir = base / "sheet" / "06_merge_by_lookup"
    _request(
        tdir,
        "In `orders_customers.xlsx` the Orders sheet only has a customer id. Add the customer "
        "name and region next to each order, looked up from the Customers sheet with a lookup "
        "formula (VLOOKUP or XLOOKUP). If an id is not in the list, show Not found. "
        "Save it as `orders_enriched.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Orders"
    _header(ws, ["Order ID", "Customer ID", "Amount"])
    for row in ORDERS6:
        ws.append(list(row))
    cs = wb.create_sheet("Customers")
    _header(cs, ["Customer ID", "Name", "Region"])
    for row in CUSTOMERS:
        cs.append(list(row))
    _save(wb, tdir / "orders_customers.xlsx")
    cached: Cached = {}
    ws["D1"], ws["E1"] = "Name", "Region"
    ws["D1"].font = ws["E1"].font = HEAD_FONT
    lookup = {c[0]: c for c in CUSTOMERS}
    for i, row in enumerate(ORDERS6, 2):
        rec = lookup.get(row[1])
        _put(
            ws,
            cached,
            f"D{i}",
            f'=IFERROR(VLOOKUP(B{i},Customers!$A$2:$C$6,2,FALSE),"Not found")',
            rec[1] if rec else "Not found",
        )
        _put(
            ws,
            cached,
            f"E{i}",
            f'=IFERROR(VLOOKUP(B{i},Customers!$A$2:$C$6,3,FALSE),"Not found")',
            rec[2] if rec else "Not found",
        )
    _save(wb, tdir / "reference" / "orders_enriched.xlsx", cached)


# --- 07 ---------------------------------------------------------------------------------------


def gen_07(base: Path) -> None:
    tdir = base / "sheet" / "07_loan_schedule"
    _request(
        tdir,
        "Read `loan_terms.txt` and build a loan payment schedule in `loan_schedule.xlsx`, one "
        "row per month with the columns Month, Payment, Interest, Principal and Balance. Use "
        "formulas so the numbers follow from the loan amount, the rate and the term, and the "
        "balance must reach zero after the last payment.",
    )
    (tdir / "loan_terms.txt").write_text(
        "Loan for the new delivery van, from Example Ltd's bank\n"
        "Amount borrowed: 12,000\n"
        "Annual interest rate: 6%\n"
        "Term: 12 monthly payments, equal instalments, first one a month after the loan starts\n",
        encoding="utf-8",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Schedule"
    _header(ws, ["Month", "Payment", "Interest", "Principal", "Balance"])
    cached: Cached = {}
    rate, pay, bal = 0.06 / 12, 0.0, 12000.0
    pay = 12000 * rate * (1 + rate) ** 12 / ((1 + rate) ** 12 - 1)
    for m in range(1, 13):
        r = m + 1
        interest = bal * rate
        princ = pay - interest
        ws[f"A{r}"] = m
        if m == 1:
            _put(ws, cached, f"B{r}", "=PMT(0.06/12,12,-12000)", pay)
            _put(ws, cached, f"C{r}", "=12000*0.06/12", interest)
            bal -= princ
            _put(ws, cached, f"D{r}", f"=B{r}-C{r}", princ)
            _put(ws, cached, f"E{r}", f"=12000-D{r}", bal)
        else:
            prev = bal
            _put(ws, cached, f"B{r}", f"=B{r - 1}", pay)
            _put(ws, cached, f"C{r}", f"=E{r - 1}*0.06/12", interest)
            bal = prev - princ
            _put(ws, cached, f"D{r}", f"=B{r}-C{r}", princ)
            _put(ws, cached, f"E{r}", f"=E{r - 1}-D{r}", bal)
    _save(wb, tdir / "reference" / "loan_schedule.xlsx", cached)


# --- 08 ---------------------------------------------------------------------------------------

HOURS = [
    ("Employee 1", "Week 1", 38.0, 20.0),
    ("Employee 1", "Week 2", 44.5, 20.0),
    ("Employee 2", "Week 1", 40.0, 18.0),
    ("Employee 2", "Week 2", 46.0, 18.0),
    ("Employee 3", "Week 1", 52.0, 25.0),
    ("Employee 3", "Week 2", 35.5, 25.0),
]


def gen_08(base: Path) -> None:
    tdir = base / "sheet" / "08_timesheet_overtime"
    _request(
        tdir,
        "`timesheet.xlsx` has the weekly hours of three employees. Anything over 40 hours a "
        "week is overtime paid at one and a half times the hourly rate. Add the columns Regular "
        "Hours, Overtime Hours and Pay with formulas, and a Total line for the pay at the "
        "bottom. Save it as `timesheet_pay.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Hours"
    _header(ws, ["Employee", "Week", "Hours Worked", "Hourly Rate"])
    for row in HOURS:
        ws.append(list(row))
    _save(wb, tdir / "timesheet.xlsx")
    cached: Cached = {}
    for col, label in zip("EFG", ["Regular Hours", "Overtime Hours", "Pay"], strict=True):
        ws[f"{col}1"] = label
        ws[f"{col}1"].font = HEAD_FONT
    total = 0.0
    for i, (_, _, hrs, rate) in enumerate(HOURS, 2):
        reg, ot = min(hrs, 40.0), max(hrs - 40.0, 0.0)
        pay = reg * rate + ot * rate * 1.5
        total += pay
        _put(ws, cached, f"E{i}", f"=MIN(C{i},40)", reg)
        _put(ws, cached, f"F{i}", f"=MAX(C{i}-40,0)", ot)
        _put(ws, cached, f"G{i}", f"=E{i}*D{i}+F{i}*D{i}*1.5", pay)
    ws["A8"] = "Total"
    _put(ws, cached, "G8", "=SUM(G2:G7)", total)
    _save(wb, tdir / "reference" / "timesheet_pay.xlsx", cached)


# --- 09 ---------------------------------------------------------------------------------------

STOCK = [
    ("SKU-001", "Copy paper A4", 120, 50),
    ("SKU-002", "Toner black", 4, 5),
    ("SKU-003", "Stapler", 15, 5),
    ("SKU-004", "Envelopes DL", 30, 100),
    ("SKU-005", "Ballpoint pens", 200, 200),
    ("SKU-006", "Whiteboard markers", 9, 20),
    ("SKU-007", "Sticky notes", 75, 40),
    ("SKU-008", "Binder clips", 3, 10),
]


def gen_09(base: Path) -> None:
    tdir = base / "sheet" / "09_inventory_reorder"
    _request(
        tdir,
        "In `stock.xlsx` add an Action column that says Reorder when the quantity on hand is "
        "at or below the reorder level and OK otherwise, using an IF formula. Also colour the "
        "Reorder rows yellow, ideally with conditional formatting. Save it as "
        "`stock_flagged.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Stock"
    _header(ws, ["SKU", "Description", "On Hand", "Reorder Level"])
    for row in STOCK:
        ws.append(list(row))
    _save(wb, tdir / "stock.xlsx")
    cached: Cached = {}
    ws["E1"] = "Action"
    ws["E1"].font = HEAD_FONT
    for i, row in enumerate(STOCK, 2):
        _put(
            ws,
            cached,
            f"E{i}",
            f'=IF(C{i}<=D{i},"Reorder","OK")',
            "Reorder" if row[2] <= row[3] else "OK",
        )
    ws.conditional_formatting.add("A2:E9", FormulaRule(formula=['$E2="Reorder"'], fill=YELLOW))
    _save(wb, tdir / "reference" / "stock_flagged.xlsx", cached)


# --- 10 ---------------------------------------------------------------------------------------

PRODUCTS = [
    ["sku", "name", "price", "stock", "added"],
    ["00123", "Desk lamp", "24.90", "35", "2026-01-12"],
    ["00124", "Monitor stand", "39.00", "12", "2026-01-15"],
    ["00207", "USB hub", "18.50", "80", "2026-02-02"],
    ["00311", "Notebook A5", "3.25", "400", "2026-02-20"],
    ["00312", "Notebook A4", "4.75", "260", "2026-02-20"],
    ["00450", "Office chair", "149.00", "7", "2026-03-01"],
]


def gen_10(base: Path) -> None:
    tdir = base / "sheet" / "10_csv_to_typed_xlsx"
    _request(
        tdir,
        "Turn `products.csv` into an Excel file `products.xlsx` with a sheet called Products. "
        "Price must be a number, stock a whole number and added a real date, but the sku must "
        "stay text so the leading zeros survive. Make the header row bold with a coloured "
        "background and freeze it so it stays visible when scrolling.",
    )
    _write_csv(tdir / "products.csv", PRODUCTS)
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Products"
    ws.append(PRODUCTS[0])
    for cell in ws[1]:
        cell.font = Font(bold=True, color="FFFFFF")
        cell.fill = BLUE
    for sku, name, price, stock, added in PRODUCTS[1:]:
        ws.append([sku, name, float(price), int(stock), dt.datetime.fromisoformat(added)])
        ws.cell(row=ws.max_row, column=3).number_format = "0.00"
        ws.cell(row=ws.max_row, column=5).number_format = "yyyy-mm-dd"
    ws.freeze_panes = "A2"
    _save(wb, tdir / "reference" / "products.xlsx")


# --- 11 ---------------------------------------------------------------------------------------

REPS = [
    ("Rep A", 32000.0),
    ("Rep B", 50000.0),
    ("Rep C", 78500.0),
    ("Rep D", 100000.0),
    ("Rep E", 125000.0),
    ("Rep F", 49999.0),
]
TIERS = [(0, 0.04), (50000, 0.06), (100000, 0.08)]


def _rate(sales: float) -> float:
    return [r for lo, r in TIERS if sales >= lo][-1]


def gen_11(base: Path) -> None:
    tdir = base / "sheet" / "11_commission_tiers"
    _request(
        tdir,
        "`reps.xlsx` has each rep's sales and a Rates sheet with the commission tiers. Add a "
        "Rate column and a Commission column on the Sales sheet, with formulas that pick the "
        "rate from the Rates sheet (a sale of exactly the tier's minimum gets that tier), and "
        "a Total commission line at the bottom. Save it as `commissions.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Sales"
    _header(ws, ["Rep", "Sales"])
    for row in REPS:
        ws.append(list(row))
    rs = wb.create_sheet("Rates")
    _header(rs, ["Minimum Sales", "Rate"])
    for row in TIERS:
        rs.append(list(row))
    _save(wb, tdir / "reps.xlsx")
    cached: Cached = {}
    ws["C1"], ws["D1"] = "Rate", "Commission"
    ws["C1"].font = ws["D1"].font = HEAD_FONT
    total = 0.0
    for i, (_, sales) in enumerate(REPS, 2):
        rate = _rate(sales)
        total += sales * rate
        _put(
            ws,
            cached,
            f"C{i}",
            f"=IF(B{i}>=Rates!$A$4,Rates!$B$4,IF(B{i}>=Rates!$A$3,Rates!$B$3,Rates!$B$2))",
            rate,
        )
        _put(ws, cached, f"D{i}", f"=B{i}*C{i}", sales * rate)
    ws["A8"] = "Total commission"
    _put(ws, cached, "D8", "=SUM(D2:D7)", total)
    _save(wb, tdir / "reference" / "commissions.xlsx", cached)


# --- 12 ---------------------------------------------------------------------------------------

EXPENSES = [
    (dt.datetime(2026, 2, 3), "Employee 1", "Travel", 412.30),
    (dt.datetime(2026, 2, 4), "Employee 2", "Meals", 58.00),
    (dt.datetime(2026, 2, 6), "Employee 3", "Travel", 1180.00),
    (dt.datetime(2026, 2, 9), "Employee 1", "Software", 299.00),
    (dt.datetime(2026, 2, 10), "Employee 4", "Travel", 87.45),
    (dt.datetime(2026, 2, 12), "Employee 2", "Travel", 640.10),
    (dt.datetime(2026, 2, 13), "Employee 3", "Meals", 121.50),
    (dt.datetime(2026, 2, 16), "Employee 5", "Travel", 905.75),
    (dt.datetime(2026, 2, 18), "Employee 4", "Office", 75.20),
    (dt.datetime(2026, 2, 19), "Employee 1", "Travel", 233.00),
    (dt.datetime(2026, 2, 23), "Employee 5", "Travel", 1522.60),
    (dt.datetime(2026, 2, 24), "Employee 2", "Software", 1800.00),
    (dt.datetime(2026, 2, 25), "Employee 3", "Travel", 310.40),
    (dt.datetime(2026, 2, 26), "Employee 4", "Meals", 64.90),
    (dt.datetime(2026, 2, 27), "Employee 5", "Travel", 770.00),
]


def gen_12(base: Path) -> None:
    tdir = base / "sheet" / "12_expense_top_five"
    _request(
        tdir,
        "From `expenses.xlsx` find the five biggest Travel expenses. Make a new workbook "
        "`top_expenses.xlsx` with one sheet called Top 5 that has the same columns as the "
        "original and only those five rows, largest amount first. Only Travel counts.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Expenses"
    _header(ws, ["Date", "Employee", "Category", "Amount"])
    for row in EXPENSES:
        ws.append(list(row))
        ws.cell(row=ws.max_row, column=1).number_format = "yyyy-mm-dd"
    _save(wb, tdir / "expenses.xlsx")
    out = openpyxl.Workbook()
    top = out.active
    top.title = "Top 5"
    _header(top, ["Date", "Employee", "Category", "Amount"])
    travel = sorted((r for r in EXPENSES if r[2] == "Travel"), key=lambda r: -r[3])[:5]
    for row in travel:
        top.append(list(row))
        top.cell(row=top.max_row, column=1).number_format = "yyyy-mm-dd"
    _save(out, tdir / "reference" / "top_expenses.xlsx")


# --- 13 ---------------------------------------------------------------------------------------

STAFF = [
    (101, "Ann Clarke", "Sales, EMEA", 52000, "ann.clarke@example.test", "probation"),
    (102, "Ben Okafor", "Finance", 61000, "ben.okafor@example.test", ""),
    (103, "Chloe Martin", "Support", 38000, "chloe.martin@example.test", "part time"),
    (104, "Dmitri Ivanov", "Engineering", 74000, "dmitri.ivanov@example.test", ""),
    (105, "Eva Novak", "Finance", 58000, "eva.novak@example.test", ""),
    (106, "Farah Haddad", "Sales, EMEA", 49500, "farah.haddad@example.test", "new"),
]
STAFF_OUT = [["Name", "Department", "Email"]] + [[r[1], r[2], r[4]] for r in STAFF]


def gen_13(base: Path) -> None:
    tdir = base / "sheet" / "13_xlsx_to_csv_columns"
    _request(
        tdir,
        "From the Staff sheet of `staff.xlsx` (ignore the Summary sheet) make a CSV file "
        "`staff_contacts.csv` with only three columns in this order: Name, Department and "
        "Email. Leave out salaries and notes, and keep the header row.",
    )
    wb = openpyxl.Workbook()
    summary = wb.active
    summary.title = "Summary"
    _header(summary, ["Metric", "Value"])
    summary.append(["Headcount", len(STAFF)])
    summary.append(["Payroll", sum(r[3] for r in STAFF)])
    ws = wb.create_sheet("Staff")
    _header(ws, ["Employee ID", "Name", "Department", "Salary", "Email", "Notes"])
    for row in STAFF:
        ws.append(list(row))
    _save(wb, tdir / "staff.xlsx")
    _write_csv(tdir / "reference" / "staff_contacts.csv", STAFF_OUT)


# --- 14 ---------------------------------------------------------------------------------------

GRADES = [
    ("Student 1", 78, 82, 91, 85),
    ("Student 2", 90, 94, 88, 97),
    ("Student 3", 55, 61, 58, 64),
    ("Student 4", 70, 75, 80, 72),
    ("Student 5", 88, 79, 92, 90),
    ("Student 6", 64, 70, 66, 59),
    ("Student 7", 95, 91, 97, 93),
    ("Student 8", 82, 85, 79, 88),
]


def gen_14(base: Path) -> None:
    tdir = base / "sheet" / "14_grade_book"
    _request(
        tdir,
        "In `grades.xlsx` add an Average column for each student (the four scores), with a "
        "formula, and a Rank column where 1 is the highest average. Also add a Class Average "
        "line at the bottom of the average column. Save the workbook as `gradebook.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Grades"
    _header(ws, ["Student", "Test 1", "Test 2", "Test 3", "Exam"])
    for row in GRADES:
        ws.append(list(row))
    _save(wb, tdir / "grades.xlsx")
    cached: Cached = {}
    ws["F1"], ws["G1"] = "Average", "Rank"
    ws["F1"].font = ws["G1"].font = HEAD_FONT
    avgs = [sum(r[1:]) / 4 for r in GRADES]
    for i, avg in enumerate(avgs, 2):
        _put(ws, cached, f"F{i}", f"=AVERAGE(B{i}:E{i})", avg)
        _put(ws, cached, f"G{i}", f"=RANK(F{i},$F$2:$F$9)", 1 + sum(1 for a in avgs if a > avg))
    ws["A10"] = "Class Average"
    _put(ws, cached, "F10", "=AVERAGE(F2:F9)", sum(avgs) / len(avgs))
    _save(wb, tdir / "reference" / "gradebook.xlsx", cached)


# --- 15 ---------------------------------------------------------------------------------------

REVENUE = [
    ("Consulting", 480000, 531000),
    ("Licences", 250000, 238000),
    ("Support", 120000, 138000),
    ("Training", 64000, 64000),
    ("Hardware", 90000, 72000),
]


def gen_15(base: Path) -> None:
    tdir = base / "sheet" / "15_year_over_year"
    _request(
        tdir,
        "`revenue.xlsx` has the revenue of each product line for 2025 and 2026. Add a Change "
        "column (2026 minus 2025) and a Change % column (the change as a percentage of 2025, "
        "formatted as a percentage), both with formulas, and a Total line at the bottom with "
        "the same columns. Save it as `revenue_variance.xlsx`.",
    )
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Revenue"
    _header(ws, ["Product Line", "2025", "2026"])
    for row in REVENUE:
        ws.append(list(row))
    _save(wb, tdir / "revenue.xlsx")
    cached: Cached = {}
    ws["D1"], ws["E1"] = "Change", "Change %"
    ws["D1"].font = ws["E1"].font = HEAD_FONT
    for i, (_, a, b) in enumerate(REVENUE, 2):
        _put(ws, cached, f"D{i}", f"=C{i}-B{i}", b - a)
        _put(ws, cached, f"E{i}", f"=(C{i}-B{i})/B{i}", (b - a) / a)
        ws[f"E{i}"].number_format = "0.0%"
    ta, tb = sum(r[1] for r in REVENUE), sum(r[2] for r in REVENUE)
    ws["A7"] = "Total"
    _put(ws, cached, "B7", "=SUM(B2:B6)", ta)
    _put(ws, cached, "C7", "=SUM(C2:C6)", tb)
    _put(ws, cached, "D7", "=C7-B7", tb - ta)
    _put(ws, cached, "E7", "=(C7-B7)/B7", (tb - ta) / ta)
    ws["E7"].number_format = "0.0%"
    _save(wb, tdir / "reference" / "revenue_variance.xlsx", cached)


def generate_sheet(base: Path) -> None:
    """Write the 15 spreadsheet task folders below ``base / "sheet"``.

    Args:
        base: The ``tests/desk`` folder. ``check.py`` files are hand-written and left alone.
    """
    for gen in (
        gen_01, gen_02, gen_03, gen_04, gen_05, gen_06, gen_07, gen_08,
        gen_09, gen_10, gen_11, gen_12, gen_13, gen_14, gen_15,
    ):  # fmt: skip
        gen(base)
