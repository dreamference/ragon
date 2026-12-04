"""Fixture generator for the PDF reading and forms desk tasks 01 through 15."""

from __future__ import annotations

import csv
from pathlib import Path

import openpyxl

from tests.desk._gen_doc_a import new_docx, save_docx
from tests.desk._pdf_gen import write_acroform_pdf, write_text_pdf

KIND = "pdf"


def _task(base: Path, slug: str, request: str) -> Path:
    tdir = base / KIND / slug
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "reference").mkdir(parents=True, exist_ok=True)
    (tdir / "request.md").write_text(request.strip() + "\n", encoding="utf-8")
    return tdir


def _csv(path: Path, rows: list[list[str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        csv.writer(handle).writerows(rows)


def gen_01(base: Path) -> None:
    t = _task(
        base,
        "01_fill_form_from_data_sheet",
        "Fill in the form `vendor_form.pdf` with the details from `vendor.csv` and save it as "
        "`vendor_form_filled.pdf`. Every field on the form should be filled and the form should "
        "stay fillable.",
    )
    fields = [
        ("company", "Company"),
        ("contact_role", "Contact role"),
        ("email", "Email"),
        ("phone", "Phone"),
        ("country", "Country"),
    ]
    values = {
        "company": "Example Components Ltd",
        "contact_role": "Procurement Officer",
        "email": "procurement@example.test",
        "phone": "+44 20 7946 0100",
        "country": "United Kingdom",
    }
    _csv(t / "inputs" / "vendor.csv", [list(values), list(values.values())])
    write_acroform_pdf(
        t / "inputs" / "vendor_form.pdf", "Vendor Registration", [(n, lbl, "") for n, lbl in fields]
    )
    write_acroform_pdf(
        t / "reference" / "vendor_form_filled.pdf",
        "Vendor Registration",
        [(n, lbl, values[n]) for n, lbl in fields],
    )


def gen_02(base: Path) -> None:
    t = _task(
        base,
        "02_statement_table_to_xlsx",
        "The table of transactions in `statement.pdf` needs to go into a spreadsheet. Save it as "
        "`statement.xlsx` with a header row (Date, Description, Amount) and one row per "
        "transaction, amounts as numbers, not text.",
    )
    rows = [
        ("2026-01-03", "Office supplies", -84.20),
        ("2026-01-07", "Customer payment INV-7101", 1240.50),
        ("2026-01-12", "Courier charges", -36.75),
        ("2026-01-18", "Customer payment INV-7102", 860.00),
        ("2026-01-22", "Software subscription", -129.00),
        ("2026-01-29", "Equipment repair", -310.40),
    ]
    lines = [
        "Business Account Statement - January 2026",
        "Date        Description                    Amount",
    ]
    lines += [f"{d}  {desc:<30} {amt:,.2f}" for d, desc, amt in rows]
    write_text_pdf(t / "inputs" / "statement.pdf", [lines])
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.append(["Date", "Description", "Amount"])
    for row in rows:
        ws.append(list(row))
    wb.save(t / "reference" / "statement.xlsx")


def _part(name: str, n: int) -> list[str]:
    return [f"{name} - page {n}", f"Body text of {name}, page {n}."]


def gen_03(base: Path) -> None:
    t = _task(
        base,
        "03_merge_three_pdfs_in_order",
        "Combine the three PDFs into one file called `combined_pack.pdf` in this order: "
        "`ops_part3.pdf` first, then `ops_part1.pdf`, then `ops_part2.pdf`. Keep every page.",
    )
    sizes = {"ops_part1": 2, "ops_part2": 1, "ops_part3": 3}
    for name, n in sizes.items():
        write_text_pdf(t / "inputs" / f"{name}.pdf", [_part(name, i + 1) for i in range(n)])
    pages = [_part("ops_part3", i + 1) for i in range(3)] + [
        _part("ops_part1", i + 1) for i in range(2)
    ]
    pages += [_part("ops_part2", 1)]
    write_text_pdf(t / "reference" / "combined_pack.pdf", pages)


_FACTS = {
    3: "Records are retained for 7 years after closure.",
    11: "Security incidents must be reported within 4 hours.",
    19: "The policy is reviewed every 18 months by the Compliance Officer.",
    27: "Spending above $250,000 needs approval by the Finance Committee.",
}


def gen_04(base: Path) -> None:
    t = _task(
        base,
        "04_summarise_long_pdf_one_page",
        "Read `governance_policy.pdf` and write a one-page summary for managers as "
        "`governance_summary.docx`. Keep it under 300 words, with a title, and make sure the "
        "retention period, the incident reporting deadline, the review cycle and the spending "
        "approval limit are in it.",
    )
    topics = ["access control", "vendor selection", "data handling", "training", "audit", "backups"]
    pages = []
    for n in range(1, 31):
        topic = topics[n % len(topics)]
        lines = [f"Section {n}: General rules on {topic}"]
        lines.append(f"Staff follow the standard procedure for {topic} described in annex {n}.")
        lines.append(f"Exceptions to the {topic} procedure are recorded in the section {n} log.")
        if n in _FACTS:
            lines.append(_FACTS[n])
        pages.append(lines)
    write_text_pdf(t / "inputs" / "governance_policy.pdf", pages)
    doc = new_docx()
    doc.add_heading("Governance Policy Summary for Managers", level=0)
    for fact in _FACTS.values():
        doc.add_paragraph(fact)
    doc.add_paragraph("Thirty sections cover access, vendors, data, training, audit and backups.")
    save_docx(doc, t / "reference" / "governance_summary.docx")


def gen_05(base: Path) -> None:
    t = _task(
        base,
        "05_extract_page_range",
        "From `site_report.pdf` pull out pages 3 to 5 only and save them, in the same order, as "
        "`site_report_excerpt.pdf`.",
    )
    pages = [[f"Site Report - page {i}", f"Findings recorded for area {i}."] for i in range(1, 9)]
    write_text_pdf(t / "inputs" / "site_report.pdf", pages)
    write_text_pdf(t / "reference" / "site_report_excerpt.pdf", pages[2:5])


def gen_06(base: Path) -> None:
    t = _task(
        base,
        "06_fix_sideways_pages",
        "Some pages of `scan_batch.pdf` came out of the scanner sideways. Turn them so that every "
        "page is upright, keep the page order, and save the result as `scan_batch_fixed.pdf`.",
    )
    pages = [[f"Delivery note {i}", f"Pallets received: {i * 4}"] for i in range(1, 6)]
    write_text_pdf(t / "inputs" / "scan_batch.pdf", pages, rotations={1: 90, 3: 270})
    write_text_pdf(t / "reference" / "scan_batch_fixed.pdf", pages)


def gen_07(base: Path) -> None:
    t = _task(
        base,
        "07_invoice_totals_to_csv",
        "`invoices.pdf` has one invoice per page. Make `invoice_totals.csv` with the columns "
        "`invoice`, `date` and `total`, one row per invoice, the total as a plain number.",
    )
    data = [
        ("INV-7101", "2026-02-03", 1240.50),
        ("INV-7102", "2026-02-10", 860.00),
        ("INV-7103", "2026-02-17", 2315.75),
        ("INV-7104", "2026-02-24", 99.90),
        ("INV-7105", "2026-03-02", 4080.00),
    ]
    pages = [
        [f"Invoice {n}", f"Date: {d}", "Customer: Example Retail Group", f"Total due: ${tot:,.2f}"]
        for n, d, tot in data
    ]
    write_text_pdf(t / "inputs" / "invoices.pdf", pages)
    _csv(
        t / "reference" / "invoice_totals.csv",
        [["invoice", "date", "total"]] + [[n, d, f"{x:.2f}"] for n, d, x in data],
    )


def gen_08(base: Path) -> None:
    t = _task(
        base,
        "08_expense_claim_form",
        "Fill in `expense_claim.pdf` from `receipts.txt`: claim number, period, the meals and "
        "travel totals, and the grand total. Save it as `expense_claim_filled.pdf`.",
    )
    (t / "inputs" / "receipts.txt").write_text(
        "Claim CLM-2026-031, period 2026-03.\n"
        "Meals: 18.40, 22.15, 31.00, 9.45\n"
        "Travel: 64.00, 12.50, 48.20\n"
        "Claimant role: Field Technician\n",
        encoding="utf-8",
    )
    labels = [
        ("claim_no", "Claim number"),
        ("period", "Period"),
        ("claimant_role", "Claimant role"),
        ("meals_total", "Meals total"),
        ("travel_total", "Travel total"),
        ("grand_total", "Grand total"),
    ]
    write_acroform_pdf(
        t / "inputs" / "expense_claim.pdf", "Expense Claim", [(n, lbl, "") for n, lbl in labels]
    )
    values = {
        "claim_no": "CLM-2026-031",
        "period": "2026-03",
        "claimant_role": "Field Technician",
        "meals_total": "81.00",
        "travel_total": "124.70",
        "grand_total": "205.70",
    }
    write_acroform_pdf(
        t / "reference" / "expense_claim_filled.pdf",
        "Expense Claim",
        [(n, lbl, values[n]) for n, lbl in labels],
    )


_HANDBOOK = [
    ("1. Purpose", ["Explain how shifts are planned.", "Set expectations for hand-over."]),
    (
        "2. Shift Rules",
        [
            "Shifts start at 06:00, 14:00 and 22:00.",
            "Swaps need Supervisor approval.",
            "Breaks are 30 minutes.",
        ],
    ),
    ("3. Reporting", ["Log every incident in the shift book.", "Escalate safety events at once."]),
]


def gen_09(base: Path) -> None:
    t = _task(
        base,
        "09_pdf_to_markdown",
        "Turn `shift_handbook.pdf` into Markdown, `shift_handbook.md`: the document title as a "
        "`#` heading, each numbered section title as a `##` heading and each bullet as a `-` "
        "list item. No page numbers or stray characters.",
    )
    lines = ["Shift Handbook"]
    md = ["# Shift Handbook", ""]
    for title, items in _HANDBOOK:
        lines.append(title)
        lines += [f"- {item}" for item in items]
        md += [f"## {title}", ""] + [f"- {item}" for item in items] + [""]
    write_text_pdf(t / "inputs" / "shift_handbook.pdf", [lines])
    (t / "reference" / "shift_handbook.md").write_text("\n".join(md), encoding="utf-8")


def gen_10(base: Path) -> None:
    t = _task(
        base,
        "10_remove_confidential_pages",
        "Make a public version of `board_pack.pdf` called `board_pack_public.pdf` without any "
        "page that is marked CONFIDENTIAL. Keep the other pages in their order.",
    )
    pages = []
    for i in range(1, 7):
        mark = "CONFIDENTIAL - board only" if i in (2, 5) else "Public"
        pages.append([f"Board pack - item {i}", f"Classification: {mark}", f"Content of item {i}."])
    write_text_pdf(t / "inputs" / "board_pack.pdf", pages)
    write_text_pdf(
        t / "reference" / "board_pack_public.pdf",
        [p for i, p in enumerate(pages, 1) if i not in (2, 5)],
    )


def gen_11(base: Path) -> None:
    t = _task(
        base,
        "11_compare_two_contract_versions",
        "Compare `service_v1.pdf` and `service_v2.pdf` and list what changed in `changes.md`, one "
        "bullet per change, giving the old and the new value. Do not list clauses that stayed "
        "the same.",
    )
    v1 = [
        "Service Contract",
        "Payment terms: 30 days",
        "Hourly rate: $120",
        "Term: 12 months",
        "Notice period: 60 days",
    ]
    v2 = [
        "Service Contract",
        "Payment terms: 45 days",
        "Hourly rate: $135",
        "Term: 18 months",
        "Notice period: 60 days",
    ]
    write_text_pdf(t / "inputs" / "service_v1.pdf", [v1])
    write_text_pdf(t / "inputs" / "service_v2.pdf", [v2])
    (t / "reference" / "changes.md").write_text(
        "# Changes from v1 to v2\n\n- Payment terms: 30 days -> 45 days\n"
        "- Hourly rate: $120 -> $135\n- Term: 12 months -> 18 months\n",
        encoding="utf-8",
    )


def gen_12(base: Path) -> None:
    t = _task(
        base,
        "12_parts_catalogue_to_csv",
        "Copy the parts list from `parts_catalogue.pdf` into `parts.csv` with the columns `code`, "
        "`description` and `price` (the price as a plain number), one row per part.",
    )
    parts = [
        ("P-1001", "Hex bolt M8", 0.42),
        ("P-1002", "Hex nut M8", 0.18),
        ("P-1003", "Flat washer M8", 0.07),
        ("P-1004", "Cable tie 200mm", 0.05),
        ("P-1005", "Rubber foot 20mm", 0.31),
        ("P-1006", "Panel screw M4", 0.12),
        ("P-1007", "Hinge 50mm", 2.40),
        ("P-1008", "Door handle", 4.95),
        ("P-1009", "Label roll 100", 6.10),
        ("P-1010", "Safety glove pair", 3.75),
        ("P-1011", "Pallet strap 5m", 1.85),
        ("P-1012", "Barcode scanner cradle", 74.00),
    ]
    lines = ["Parts Catalogue 2026", "Code    Description                 Price"]
    lines += [f"{c}  {d:<26} ${p:.2f}" for c, d, p in parts]
    write_text_pdf(t / "inputs" / "parts_catalogue.pdf", [lines])
    _csv(
        t / "reference" / "parts.csv",
        [["code", "description", "price"]] + [[c, d, f"{p:.2f}"] for c, d, p in parts],
    )


def gen_13(base: Path) -> None:
    t = _task(
        base,
        "13_cover_and_reorder_pages",
        "Build `final_report.pdf` from `cover.pdf` and `report.pdf`: the cover first, then the "
        "report with its Costs page moved in front of its Findings page, and the appendix last.",
    )
    report = [
        ["Summary", "Overview of the year."],
        ["Findings", "What we found."],
        ["Costs", "What it cost."],
        ["Appendix A", "Raw data."],
    ]
    cover = [["Annual Report Cover", "Example Ltd"]]
    write_text_pdf(t / "inputs" / "cover.pdf", cover)
    write_text_pdf(t / "inputs" / "report.pdf", report)
    write_text_pdf(
        t / "reference" / "final_report.pdf",
        cover + [report[0], report[2], report[1], report[3]],  # noqa: RUF005
    )


def gen_14(base: Path) -> None:
    t = _task(
        base,
        "14_batch_fill_enrolment_forms",
        "Fill one copy of `enrolment_form.pdf` for each row of `enrolments.csv` and save them in "
        "a folder `filled/` as `enrol_<employee_id>.pdf`.",
    )
    rows = [
        ("E-101", "Forklift Safety", "2026-04-06", "Warehouse Supervisor"),
        ("E-102", "First Aid", "2026-04-13", "Facilities Manager"),
        ("E-103", "Data Protection", "2026-04-20", "Operations Lead"),
    ]
    _csv(
        t / "inputs" / "enrolments.csv",
        [["employee_id", "course", "start_date", "manager_role"]] + [list(r) for r in rows],
    )
    names = [
        ("employee_id", "Employee ID"),
        ("course", "Course"),
        ("start_date", "Start date"),
        ("manager_role", "Manager role"),
    ]
    write_acroform_pdf(
        t / "inputs" / "enrolment_form.pdf", "Course Enrolment", [(n, lbl, "") for n, lbl in names]
    )
    for row in rows:
        write_acroform_pdf(
            t / "reference" / "filled" / f"enrol_{row[0]}.pdf",
            "Course Enrolment",
            [(n, lbl, row[i]) for i, (n, lbl) in enumerate(names)],
        )


def gen_15(base: Path) -> None:
    t = _task(
        base,
        "15_quarterly_growth_from_pdf",
        "`financial_summary.pdf` lists revenue by quarter. Write `growth.csv` with the columns "
        "`quarter`, `revenue` and `growth_pct`, where growth_pct is the change from the previous "
        "quarter in percent with one decimal (leave it empty for the first quarter).",
    )
    data = [("2025-Q1", 410000), ("2025-Q2", 438700), ("2025-Q3", 421100), ("2025-Q4", 472300)]
    lines = ["Financial Summary 2025", "Quarter   Revenue (USD)"] + [
        f"{q}   {r:,}" for q, r in data
    ]
    write_text_pdf(t / "inputs" / "financial_summary.pdf", [lines])
    rows = [["quarter", "revenue", "growth_pct"]]
    prev = None
    for q, r in data:
        rows.append([q, str(r), "" if prev is None else f"{(r - prev) / prev * 100:.1f}"])
        prev = r
    _csv(t / "reference" / "growth.csv", rows)


def generate_pdf(base: Path) -> None:
    """Write the fifteen PDF task folders below ``base``.

    Args:
        base: The folder that holds the ``pdf/`` task folders.
    """
    for fn in (
        gen_01,
        gen_02,
        gen_03,
        gen_04,
        gen_05,
        gen_06,
        gen_07,
        gen_08,
        gen_09,
        gen_10,
        gen_11,
        gen_12,
        gen_13,
        gen_14,
        gen_15,
    ):
        fn(base)
