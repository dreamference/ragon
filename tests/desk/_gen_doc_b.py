"""Fixture generator for doc desk tasks 09 through 15."""

from __future__ import annotations

import json
from pathlib import Path

import openpyxl

from tests.desk._gen_doc_a import add_table, new_docx, save_docx, write_csv
from tests.desk._pdf_gen import write_text_pdf


def gen_09(base: Path) -> None:
    tdir = base / "doc" / "09_sop_from_messy_notes"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "inputs" / "handover_notes.txt").write_text(
        "Cold-room backup generator monthly test notes (from Service Technician):\n"
        "- Why we run this: verify automatic backup generator readiness for Cold Room B.\n"
        "- Before starting: wear hearing protection, verify fuel tank >= 80%, notify Control Desk.\n"
        "- Steps: (1) inspect coolant & oil levels; (2) switch ATS test key to TEST; "
        "(3) verify transfer occurs in <= 8 seconds; (4) run at 75% load bank for 20 minutes; "
        "(5) log oil pressure (>= 45 PSI), coolant temp (< 92 C), and output frequency (60.0 Hz); "
        "(6) return ATS key to AUTO and confirm 5-minute cool-down.\n"
        "- If any reading fails, call Facilities Supervisor at extension 4410 immediately.\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Organize `handover_notes.txt` into a structured Standard Operating Procedure saved as "
        "`generator_test_sop.docx` with headings `Purpose`, `Safety Prerequisites`, "
        "`Test Procedure`, `Acceptance Thresholds` (as a table of parameter and target threshold), "
        "and `Escalation`.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("SOP: Cold Room B Monthly Backup Generator Test", level=0)
    doc.add_heading("Purpose", level=1)
    doc.add_paragraph("Verify automatic backup generator readiness for Cold Room B.")
    doc.add_heading("Safety Prerequisites", level=1)
    doc.add_paragraph("Wear hearing protection, verify fuel tank >= 80%, and notify Control Desk.")
    doc.add_heading("Test Procedure", level=1)
    for step in (
        "1. Inspect coolant and oil levels before startup.",
        "2. Switch Automatic Transfer Switch (ATS) test key to TEST.",
        "3. Confirm load transfer completes within <= 8 seconds.",
        "4. Operate generator at 75% load bank for 20 minutes.",
        "5. Record oil pressure, coolant temperature, and output frequency.",
        "6. Return ATS key to AUTO and observe a 5-minute cool-down.",
    ):
        doc.add_paragraph(step)
    doc.add_heading("Acceptance Thresholds", level=1)
    add_table(
        doc,
        [
            ["Parameter", "Target Threshold"],
            ["Fuel Level", ">= 80%"],
            ["Transfer Time", "<= 8 seconds"],
            ["Load Bank", "75% for 20 minutes"],
            ["Oil Pressure", ">= 45 PSI"],
            ["Coolant Temperature", "< 92 C"],
            ["Output Frequency", "60.0 Hz"],
        ],
    )
    doc.add_heading("Escalation", level=1)
    doc.add_paragraph(
        "Report any out-of-range reading immediately to Facilities Supervisor at extension 4410."
    )
    save_docx(doc, tdir / "reference" / "generator_test_sop.docx")


def gen_10(base: Path) -> None:
    tdir = base / "doc" / "10_batch_mail_merge_notices"
    members: list[list[object]] = [
        ["MemberID", "Organization", "Tier", "RenewalDate", "AnnualDuesUSD"],
        ["MEM-301", "Example Manufacturing Ltd", "Gold", "2026-05-01", "$2,400"],
        ["MEM-302", "Example Logistics Ltd", "Silver", "2026-05-15", "$1,500"],
        ["MEM-303", "Example Retail Group", "Platinum", "2026-06-01", "$3,800"],
        ["MEM-304", "Example Services Ltd", "Silver", "2026-06-15", "$1,500"],
    ]
    write_csv(tdir / "inputs" / "memberships.csv", members)
    (tdir / "inputs" / "notice_template.txt").write_text(
        "Subject: Annual Membership Renewal — {{MemberID}}\n"
        "Organization: {{Organization}}\n"
        "Membership Tier: {{Tier}}\n"
        "Renewal Due Date: {{RenewalDate}}\n"
        "Annual Dues: {{AnnualDuesUSD}}\n"
        "Please remit payment to Trade Association Billing Office before the renewal due date.\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Generate one personalized `.docx` renewal notice per row in `memberships.csv` using "
        "`notice_template.txt`, saving them under `notices/` as `notice_MEM-301.docx`, "
        "`notice_MEM-302.docx`, `notice_MEM-303.docx`, and `notice_MEM-304.docx`.\n",
        encoding="utf-8",
    )
    for row in members[1:]:
        mid, org, tier, rdate, dues = [str(x) for x in row]
        doc = new_docx()
        doc.add_heading(f"Annual Membership Renewal — {mid}", level=1)
        doc.add_paragraph(f"Organization: {org}")
        doc.add_paragraph(f"Membership Tier: {tier}")
        doc.add_paragraph(f"Renewal Due Date: {rdate}")
        doc.add_paragraph(f"Annual Dues: {dues}")
        doc.add_paragraph(
            "Please remit payment to Trade Association Billing Office before the renewal due date."
        )
        save_docx(doc, tdir / "reference" / "notices" / f"notice_{mid}.docx")


def gen_11(base: Path) -> None:
    tdir = base / "doc" / "11_quarterly_kpi_executive_brief"
    write_csv(
        tdir / "inputs" / "support_metrics.csv",
        [
            ["Month", "Tickets", "MedianResolutionHours", "CSATPct"],
            ["2026-01", 420, 3.8, 94.0],
            ["2026-02", 460, 3.5, 95.0],
            ["2026-03", 490, 3.6, 94.0],
            ["2026-04", 470, 3.3, 95.0],
        ],
    )
    write_csv(
        tdir / "inputs" / "sla_breaches.csv",
        [
            ["Category", "BreachCount"],
            ["Network", 11],
            ["Billing", 6],
            ["Hardware", 5],
            ["Portal", 4],
        ],
    )
    (tdir / "request.md").write_text(
        "Combine `support_metrics.csv` and `sla_breaches.csv` into an executive brief saved as "
        "`support_kpi_brief.docx`. Include two tables (`Monthly Metrics` and "
        "`SLA Breaches by Category`), state total ticket volume across the four months, the "
        "simple four-month average `CSATPct`, total SLA breaches, and a `Key Takeaways` section "
        "identifying the category with the highest SLA breach count.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Support Operations Executive Brief (Jan–Apr 2026)", level=0)  # noqa: RUF001
    doc.add_heading("Monthly Metrics", level=1)
    add_table(
        doc,
        [
            ["Month", "Tickets", "MedianResolutionHours", "CSATPct"],
            ["2026-01", "420", "3.8", "94.0%"],
            ["2026-02", "460", "3.5", "95.0%"],
            ["2026-03", "490", "3.6", "94.0%"],
            ["2026-04", "470", "3.3", "95.0%"],
            ["Total / Avg", "1,840", "3.55", "94.5%"],
        ],
    )
    doc.add_heading("SLA Breaches by Category", level=1)
    add_table(
        doc,
        [
            ["Category", "BreachCount"],
            ["Network", "11"],
            ["Billing", "6"],
            ["Hardware", "5"],
            ["Portal", "4"],
            ["Total", "26"],
        ],
    )
    doc.add_heading("Key Takeaways", level=1)
    doc.add_paragraph(
        "Total ticket volume reached 1,840 across Jan–Apr 2026 with a 94.5% four-month average "  # noqa: RUF001
        "CSAT. Out of 26 total SLA breaches, Network accounted for the largest share at 11 breaches."
    )
    save_docx(doc, tdir / "reference" / "support_kpi_brief.docx")


def gen_12(base: Path) -> None:
    tdir = base / "doc" / "12_job_posting_from_role_matrix"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    wb = openpyxl.Workbook()
    ws_roles = wb.active
    assert ws_roles is not None
    ws_roles.title = "Roles"
    ws_roles.append(["RoleCode", "Title", "PayBand", "Location", "ReportsTo"])
    ws_roles.append(
        [
            "ROLE-ENG-02",
            "Controls Engineer",
            "$92,000 - $108,000",
            "Plant North",
            "Engineering Lead",
        ]
    )
    ws_roles.append(
        [
            "ROLE-OPS-04",
            "Logistics Coordinator",
            "$68,000 - $78,000",
            "Central Warehouse",
            "Operations Lead",
        ]
    )
    ws_roles.append(
        ["ROLE-QA-01", "Quality Inspector", "$62,000 - $70,000", "Plant South", "Quality Engineer"]
    )

    ws_req = wb.create_sheet("Requirements")
    ws_req.append(["RoleCode", "Kind", "Detail"])
    items = [
        ("ROLE-ENG-02", "Required", "PLC ladder logic troubleshooting"),
        ("ROLE-OPS-04", "Required", "3+ years inbound and outbound freight scheduling"),
        ("ROLE-OPS-04", "Required", "Proficiency with warehouse management systems (WMS)"),
        ("ROLE-OPS-04", "Required", "Carrier SLA tracking and dock slot coordination"),
        ("ROLE-OPS-04", "Required", "Cycle-count reconciliation and discrepancy reporting"),
        ("ROLE-OPS-04", "Preferred", "Dangerous-goods shipping documentation certificate"),
        ("ROLE-OPS-04", "Preferred", "Experience with barcode scanner fleet administration"),
        ("ROLE-OPS-04", "Preferred", "Spreadsheet modeling for freight cost optimization"),
        ("ROLE-QA-01", "Required", "ISO 9001 lot sampling experience"),
    ]
    for item in items:
        ws_req.append(list(item))
    wb.save(str(tdir / "inputs" / "role_catalog.xlsx"))

    (tdir / "request.md").write_text(
        "Using `role_catalog.xlsx`, create a job posting saved as `job_posting_ROLE-OPS-04.docx` "
        "for `ROLE-OPS-04` only. Include sections `Role Summary` (title, role code, pay band, "
        "location, reporting role), `Required Qualifications`, and `Preferred Qualifications`, "
        "excluding requirements belonging to other role codes.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Job Posting: Logistics Coordinator (ROLE-OPS-04)", level=0)
    doc.add_heading("Role Summary", level=1)
    doc.add_paragraph(
        "Role Code: ROLE-OPS-04 | Title: Logistics Coordinator | Pay Band: $68,000 - $78,000 | "
        "Location: Central Warehouse | Reports To: Operations Lead"
    )
    doc.add_heading("Required Qualifications", level=1)
    for _, kind, detail in items:
        if kind == "Required" and "PLC" not in detail and "ISO 9001" not in detail:
            doc.add_paragraph(f"- {detail}")
    doc.add_heading("Preferred Qualifications", level=1)
    for _, kind, detail in items:
        if kind == "Preferred":
            doc.add_paragraph(f"- {detail}")
    save_docx(doc, tdir / "reference" / "job_posting_ROLE-OPS-04.docx")


def gen_13(base: Path) -> None:
    tdir = base / "doc" / "13_audit_findings_tracker_doc"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    findings = [
        {
            "id": "AUD-01",
            "status": "Closed",
            "severity": "Minor",
            "dept": "Receiving",
            "due": "2026-01-31",
            "action": "Relabel dock bay signage",
        },
        {
            "id": "AUD-02",
            "status": "Open",
            "severity": "Critical",
            "dept": "IT Systems",
            "due": "2026-04-10",
            "action": "Rotate backup vault encryption keys",
        },
        {
            "id": "AUD-03",
            "status": "Open",
            "severity": "Major",
            "dept": "Warehouse",
            "due": "2026-04-20",
            "action": "Repair aisle 4 emergency exit sensor",
        },
        {
            "id": "AUD-04",
            "status": "Closed",
            "severity": "Major",
            "dept": "Procurement",
            "due": "2026-02-15",
            "action": "Archive signed supplier NDA register",
        },
        {
            "id": "AUD-05",
            "status": "Open",
            "severity": "Major",
            "dept": "Facilities",
            "due": "2026-04-25",
            "action": "Test main switchgear thermal relay",
        },
        {
            "id": "AUD-06",
            "status": "Closed",
            "severity": "Minor",
            "dept": "Finance",
            "due": "2026-02-28",
            "action": "Update petty cash dual-sign log",
        },
        {
            "id": "AUD-07",
            "status": "Open",
            "severity": "Minor",
            "dept": "Logistics",
            "due": "2026-05-05",
            "action": "Standardize pallet shrink-wrap spec",
        },
        {
            "id": "AUD-08",
            "status": "Open",
            "severity": "Major",
            "dept": "Quality",
            "due": "2026-04-30",
            "action": "Recalibrate torque bench gauges",
        },
        {
            "id": "AUD-09",
            "status": "Closed",
            "severity": "Minor",
            "dept": "HR Admin",
            "due": "2026-03-01",
            "action": "Refresh contractor badge return log",
        },
        {
            "id": "AUD-10",
            "status": "Open",
            "severity": "Minor",
            "dept": "Support",
            "due": "2026-05-12",
            "action": "Document escalation runbook v2",
        },
    ]
    (tdir / "inputs" / "findings_log.json").write_text(
        json.dumps(findings, indent=2) + "\n", encoding="utf-8"
    )
    (tdir / "request.md").write_text(
        "From `findings_log.json`, generate both `open_audit_findings.docx` and "
        "`open_audit_findings.pdf`. Include an executive summary stating total findings reviewed, "
        "closed count, and open count broken down by severity (`Critical`, `Major`, `Minor`), "
        "followed by a table containing ONLY the `Open` findings sorted by ID.\n",
        encoding="utf-8",
    )
    open_rows = [f for f in findings if f["status"] == "Open"]
    doc = new_docx()
    doc.add_heading("Open Internal Audit Findings Report", level=0)
    doc.add_paragraph(
        "Total findings reviewed: 10 | Closed: 4 | Open: 6 (1 Critical, 3 Major, 2 Minor)."
    )
    table_rows = [["ID", "Severity", "Department", "DueDate", "Action"]]
    for item in open_rows:
        table_rows.append([item["id"], item["severity"], item["dept"], item["due"], item["action"]])
    add_table(doc, table_rows)
    save_docx(doc, tdir / "reference" / "open_audit_findings.docx")

    pdf_lines = [
        "Open Internal Audit Findings Report",
        "Total findings reviewed: 10 | Closed: 4 | Open: 6 (1 Critical, 3 Major, 2 Minor).",
    ] + [
        f"| {f['id']} | {f['severity']} | {f['dept']} | {f['due']} | {f['action']} |"
        for f in open_rows
    ]
    write_text_pdf(tdir / "reference" / "open_audit_findings.pdf", [pdf_lines])


def gen_14(base: Path) -> None:
    tdir = base / "doc" / "14_merge_chapter_drafts"
    chapters = [
        (
            "ch1_receiving.docx",
            "Chapter 1: Inbound Receiving",
            "DOC-WH-01",
            "Receiving Supervisor",
            "All inbound pallets are scanned against advance shipping notices within 30 minutes of dock arrival.",
        ),
        (
            "ch2_storage.docx",
            "Chapter 2: Putaway and Bin Storage",
            "DOC-WH-02",
            "Inventory Clerk",
            "Temperature-sensitive cartons are routed to Zone C-Cold within 15 minutes of inspection.",
        ),
        (
            "ch3_dispatch.docx",
            "Chapter 3: Outbound Dispatch",
            "DOC-WH-03",
            "Dispatch Coordinator",
            "Outbound manifests require dual barcode verification before trailer seal application.",
        ),
    ]
    for fname, title, code, owner, body in chapters:
        ch_doc = new_docx()
        ch_doc.add_heading(title, level=1)
        ch_doc.add_paragraph(f"Document Code: {code} | Owner Role: {owner}")
        ch_doc.add_paragraph(body)
        save_docx(ch_doc, tdir / "inputs" / fname)

    (tdir / "request.md").write_text(
        "Combine `ch1_receiving.docx`, `ch2_storage.docx`, and `ch3_dispatch.docx` in chapter "
        "order into `warehouse_manual.docx`. Add main title `Warehouse Operations Manual`, a "
        "front `Chapter Index` table (`Chapter`, `Title`, `DocumentCode`, `OwnerRole`), and "
        "explicit page breaks separating the chapters.\n",
        encoding="utf-8",
    )
    merged = new_docx()
    merged.add_heading("Warehouse Operations Manual", level=0)
    merged.add_heading("Chapter Index", level=1)
    add_table(
        merged,
        [
            ["Chapter", "Title", "DocumentCode", "OwnerRole"],
            ["1", "Inbound Receiving", "DOC-WH-01", "Receiving Supervisor"],
            ["2", "Putaway and Bin Storage", "DOC-WH-02", "Inventory Clerk"],
            ["3", "Outbound Dispatch", "DOC-WH-03", "Dispatch Coordinator"],
        ],
    )
    for _fname, title, code, owner, body in chapters:
        merged.add_page_break()
        merged.add_heading(title, level=1)
        merged.add_paragraph(f"Document Code: {code} | Owner Role: {owner}")
        merged.add_paragraph(body)
    save_docx(merged, tdir / "reference" / "warehouse_manual.docx")


def gen_15(base: Path) -> None:
    tdir = base / "doc" / "15_project_change_request_form"
    blank = new_docx()
    blank.add_heading("Project Change Request Form", level=0)
    add_table(
        blank,
        [
            ["Field", "Entry"],
            ["Change Request ID", ""],
            ["Project Name", ""],
            ["Requesting Role", ""],
            ["Schedule Impact", ""],
            ["Budget Impact", ""],
            ["Revised Go-Live Date", ""],
        ],
    )
    blank.add_heading("Subsystem Impact Assessment", level=1)
    add_table(
        blank,
        [
            ["Subsystem", "RiskLevel", "Mitigation"],
            ["", "", ""],
            ["", "", ""],
            ["", "", ""],
        ],
    )
    save_docx(blank, tdir / "inputs" / "blank_change_request.docx")

    (tdir / "inputs" / "cr_brief.md").write_text(
        "# Change Brief CR-2026-014\n\n"
        "- **Project Name:** Inventory Barcode Upgrade\n"
        "- **Requesting Role:** Warehouse Supervisor\n"
        "- **Schedule Impact:** +12 business days\n"
        "- **Budget Impact:** +$9,400\n"
        "- **Revised Go-Live Date:** 2026-07-15\n\n"
        "## Affected Subsystems\n"
        "1. `Scanner Firmware` — Medium — Pilot on 5 handheld units before full rollout\n"
        "2. `WMS Sync Queue` — High — Add retry buffer and staging replay test\n"
        "3. `Label Printer Pool` — Low — Preload updated ZPL template during Sunday window\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Complete `blank_change_request.docx` using all details in `cr_brief.md` (both the "
        "header form table and the three-row `Subsystem Impact Assessment` table) and save the "
        "completed form as `change_request_CR-2026-014.docx`.\n",
        encoding="utf-8",
    )

    filled = new_docx()
    filled.add_heading("Project Change Request Form", level=0)
    add_table(
        filled,
        [
            ["Field", "Entry"],
            ["Change Request ID", "CR-2026-014"],
            ["Project Name", "Inventory Barcode Upgrade"],
            ["Requesting Role", "Warehouse Supervisor"],
            ["Schedule Impact", "+12 business days"],
            ["Budget Impact", "+$9,400"],
            ["Revised Go-Live Date", "2026-07-15"],
        ],
    )
    filled.add_heading("Subsystem Impact Assessment", level=1)
    add_table(
        filled,
        [
            ["Subsystem", "RiskLevel", "Mitigation"],
            ["Scanner Firmware", "Medium", "Pilot on 5 handheld units before full rollout"],
            ["WMS Sync Queue", "High", "Add retry buffer and staging replay test"],
            ["Label Printer Pool", "Low", "Preload updated ZPL template during Sunday window"],
        ],
    )
    save_docx(filled, tdir / "reference" / "change_request_CR-2026-014.docx")


def generate_doc_b(base: Path) -> None:
    for fn in (gen_09, gen_10, gen_11, gen_12, gen_13, gen_14, gen_15):
        fn(base)
