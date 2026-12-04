"""Fixture generator for doc desk tasks 01 through 08."""

from __future__ import annotations

import csv
import datetime as dt
import json
from pathlib import Path

import docx
import openpyxl

from tests.desk._pdf_gen import write_text_pdf

FIXED_DT = dt.datetime(2026, 1, 15, 9, 0, tzinfo=dt.UTC)


def new_docx() -> docx.Document:  # type: ignore[valid-type]
    doc = docx.Document()
    doc.core_properties.author = "Example Ltd"
    doc.core_properties.created = FIXED_DT
    doc.core_properties.modified = FIXED_DT
    return doc


def save_docx(doc: docx.Document, path: Path) -> None:  # type: ignore[valid-type]
    path.parent.mkdir(parents=True, exist_ok=True)
    doc.save(str(path))


def add_table(doc: docx.Document, rows: list[list[str]]) -> None:  # type: ignore[valid-type]
    tbl = doc.add_table(rows=len(rows), cols=len(rows[0]))
    for r_idx, row in enumerate(rows):
        for c_idx, val in enumerate(row):
            tbl.cell(r_idx, c_idx).text = val


def write_csv(path: Path, rows: list[list[object]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        csv.writer(handle).writerows(rows)


def gen_01(base: Path) -> None:
    tdir = base / "doc" / "01_letter_from_bullets"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "inputs" / "notes.txt").write_text(
        "- Sender: Facilities Manager, Example Ltd\n"
        "- Recipient: Property Management Office, Harbour Business Park\n"
        "- Premises: Suite 4B, 100 Example Street, Sampleton\n"
        "- Reference code: REF-LEASE-408\n"
        "- Current lease expiry: 2026-06-30\n"
        "- Requested renewal term: 24 months (2026-07-01 through 2028-06-30)\n"
        "- Proposed monthly rent: $4,850\n"
        "- Requested written confirmation deadline: 2026-04-15\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Write a formal one-page business letter saved as `lease_renewal_letter.docx` using the "
        "points in `notes.txt`. Address it to the Property Management Office at Harbour Business "
        "Park from the Facilities Manager at Example Ltd, include every date, amount, term, suite, "
        "and reference code (`REF-LEASE-408`), and format it as complete prose paragraphs rather "
        "than raw bullet shorthand.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_paragraph("Example Ltd — Facilities Office\n100 Example Street, Suite 4B, Sampleton")
    doc.add_paragraph("Date: 2026-03-15\nReference: REF-LEASE-408")
    doc.add_paragraph("Property Management Office\nHarbour Business Park")
    doc.add_paragraph("Dear Property Management Office,")
    doc.add_paragraph(
        "On behalf of Example Ltd, I am writing regarding our commercial tenancy at Suite 4B, "
        "Harbour Business Park, under reference REF-LEASE-408, which is scheduled to expire on "
        "2026-06-30."
    )
    doc.add_paragraph(
        "Example Ltd wishes to exercise a renewal for a 24-month term running from 2026-07-01 "
        "through 2028-06-30 at a proposed monthly rent of $4,850 under existing service terms."
    )
    doc.add_paragraph(
        "Please provide written confirmation of the renewal terms on or before 2026-04-15 so our "
        "operations team can finalize scheduling."
    )
    doc.add_paragraph("Sincerely,\nFacilities Manager\nExample Ltd")
    save_docx(doc, tdir / "reference" / "lease_renewal_letter.docx")


def gen_02(base: Path) -> None:
    tdir = base / "doc" / "02_csv_report_two_headings"
    rows: list[list[object]] = [
        ["IncidentID", "Date", "Zone", "Severity", "DowntimeHours", "CostUSD"],
        ["INC-101", "2026-01-08", "Loading", "Medium", 4, 1800],
        ["INC-102", "2026-01-19", "North", "Low", 3, 1200],
        ["INC-103", "2026-01-27", "South", "Medium", 5, 1600],
        ["INC-104", "2026-02-04", "Loading", "High", 6, 2400],
        ["INC-105", "2026-02-14", "North", "High", 7, 2900],
        ["INC-106", "2026-02-23", "Loading", "Medium", 5, 2100],
        ["INC-107", "2026-03-06", "South", "Low", 3, 1100],
        ["INC-108", "2026-03-18", "North", "Medium", 4, 1500],
    ]
    write_csv(tdir / "inputs" / "incidents.csv", rows)
    (tdir / "request.md").write_text(
        "Read `incidents.csv` and create a formatted report saved as `incident_report.docx`. "
        "Use two section headings, `Overview` and `Zone Breakdown`. In `Overview`, state the "
        "total incident count, total downtime hours, and total cost in USD. Under `Zone Breakdown`, "
        "include a table summarizing incident count, downtime hours, and cost in USD for each zone "
        "(`Loading`, `North`, `South`) plus a `Total` row.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Quarterly Equipment Incident Report", level=0)
    doc.add_heading("Overview", level=1)
    doc.add_paragraph(
        "During Q1 2026, Central Warehouse recorded 8 equipment incidents totaling 37 downtime "
        "hours and $14,600 in direct repair and recovery costs."
    )
    doc.add_heading("Zone Breakdown", level=1)
    add_table(
        doc,
        [
            ["Zone", "Incidents", "DowntimeHours", "CostUSD"],
            ["Loading", "3", "15", "$6,300"],
            ["North", "3", "14", "$5,600"],
            ["South", "2", "8", "$2,700"],
            ["Total", "8", "37", "$14,600"],
        ],
    )
    save_docx(doc, tdir / "reference" / "incident_report.docx")


def gen_03(base: Path) -> None:
    tdir = base / "doc" / "03_fill_template_from_sheet"
    tmpl = new_docx()
    tmpl.add_heading("Managed Support Agreement — {{CONTRACT_ID}}", level=1)
    tmpl.add_paragraph(
        "This Managed Support Agreement ({{CONTRACT_ID}}) is entered into between Example Ltd and "
        "{{CLIENT_ORG}}, effective {{START_DATE}} through {{END_DATE}}."
    )
    tmpl.add_paragraph(
        "Standard Terms: Preventative maintenance windows occur on Sundays between 02:00 and 05:00 "
        "UTC. Primary coordination is assigned to {{ACCOUNT_ROLE}}."
    )
    add_table(
        tmpl,
        [
            ["Field", "Value"],
            ["Contract ID", "{{CONTRACT_ID}}"],
            ["Client Organization", "{{CLIENT_ORG}}"],
            ["Monthly Retainer", "{{MONTHLY_FEE}}"],
            ["Included Annual Hours", "{{ANNUAL_CAP_HOURS}}"],
            ["Assigned Role", "{{ACCOUNT_ROLE}}"],
        ],
    )
    save_docx(tmpl, tdir / "inputs" / "service_agreement_template.docx")

    wb = openpyxl.Workbook()
    ws = wb.active
    assert ws is not None
    ws.title = "Contracts"
    ws.append(
        [
            "CONTRACT_ID",
            "CLIENT_ORG",
            "START_DATE",
            "END_DATE",
            "MONTHLY_FEE",
            "ANNUAL_CAP_HOURS",
            "ACCOUNT_ROLE",
        ]
    )
    ws.append(
        [
            "CTR-2026-018",
            "Example Retail Group",
            "2026-02-01",
            "2027-01-31",
            "$2,500",
            90,
            "Support Lead",
        ]
    )
    ws.append(
        [
            "CTR-2026-019",
            "Example Logistics Ltd",
            "2026-03-01",
            "2027-02-28",
            "$3,200",
            120,
            "Account Manager",
        ]
    )
    ws.append(
        [
            "CTR-2026-020",
            "Example Manufacturing Ltd",
            "2026-04-01",
            "2027-03-31",
            "$4,100",
            160,
            "Regional Director",
        ]
    )
    wb.save(str(tdir / "inputs" / "contracts.xlsx"))

    (tdir / "request.md").write_text(
        "Fill `service_agreement_template.docx` using the row for contract `CTR-2026-019` in "
        "`contracts.xlsx`. Replace every `{{...}}` placeholder in both the paragraphs and the "
        "schedule table while keeping all standard agreement clauses unchanged, and save the "
        "result as `service_agreement_CTR-2026-019.docx`.\n",
        encoding="utf-8",
    )

    ref = new_docx()
    ref.add_heading("Managed Support Agreement — CTR-2026-019", level=1)
    ref.add_paragraph(
        "This Managed Support Agreement (CTR-2026-019) is entered into between Example Ltd and "
        "Example Logistics Ltd, effective 2026-03-01 through 2027-02-28."
    )
    ref.add_paragraph(
        "Standard Terms: Preventative maintenance windows occur on Sundays between 02:00 and 05:00 "
        "UTC. Primary coordination is assigned to Account Manager."
    )
    add_table(
        ref,
        [
            ["Field", "Value"],
            ["Contract ID", "CTR-2026-019"],
            ["Client Organization", "Example Logistics Ltd"],
            ["Monthly Retainer", "$3,200"],
            ["Included Annual Hours", "120"],
            ["Assigned Role", "Account Manager"],
        ],
    )
    save_docx(ref, tdir / "reference" / "service_agreement_CTR-2026-019.docx")


def gen_04(base: Path) -> None:
    tdir = base / "doc" / "04_markdown_to_docx_and_pdf"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "inputs" / "onboarding_guide.md").write_text(
        "# New Technician Onboarding Guide\n\n"
        "## Safety Equipment\n\n"
        "All incoming field service staff at Example Ltd must collect standard protective gear "
        "from Central Stores before entering bay areas.\n\n"
        "| ItemCode | Equipment | IssueQty | InspectionCycle |\n"
        "| --- | --- | --- | --- |\n"
        "| EQ-01 | Insulated Gloves | 2 | 6 months |\n"
        "| EQ-02 | Safety Eyewear | 2 | 12 months |\n"
        "| EQ-03 | Arc-Rated Jacket | 1 | 12 months |\n"
        "| EQ-04 | Lockout Padlock Kit | 1 | 6 months |\n\n"
        "## System Access\n\n"
        "Submit ticket form SYS-ACCESS-10 through the Helpdesk Coordinator to activate badge "
        "entry and maintenance dispatch credentials.\n\n"
        "## First-Week Checklist\n\n"
        "1. Complete the 90-minute warehouse hazard walkthrough.\n"
        "2. Verify calibration tags on assigned multimeter kit.\n"
        "3. Shadow Senior Technician on two scheduled preventative inspections.\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Convert `onboarding_guide.md` into both a formatted document `onboarding_guide.docx` "
        "(using real document headings and a real table, with no raw `#` or `|` Markdown syntax) "
        "and a matching `onboarding_guide.pdf`.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("New Technician Onboarding Guide", level=0)
    doc.add_heading("Safety Equipment", level=1)
    doc.add_paragraph(
        "All incoming field service staff at Example Ltd must collect standard protective gear "
        "from Central Stores before entering bay areas."
    )
    add_table(
        doc,
        [
            ["ItemCode", "Equipment", "IssueQty", "InspectionCycle"],
            ["EQ-01", "Insulated Gloves", "2", "6 months"],
            ["EQ-02", "Safety Eyewear", "2", "12 months"],
            ["EQ-03", "Arc-Rated Jacket", "1", "12 months"],
            ["EQ-04", "Lockout Padlock Kit", "1", "6 months"],
        ],
    )
    doc.add_heading("System Access", level=1)
    doc.add_paragraph(
        "Submit ticket form SYS-ACCESS-10 through the Helpdesk Coordinator to activate badge "
        "entry and maintenance dispatch credentials."
    )
    doc.add_heading("First-Week Checklist", level=1)
    doc.add_paragraph("1. Complete the 90-minute warehouse hazard walkthrough.")
    doc.add_paragraph("2. Verify calibration tags on assigned multimeter kit.")
    doc.add_paragraph("3. Shadow Senior Technician on two scheduled preventative inspections.")
    save_docx(doc, tdir / "reference" / "onboarding_guide.docx")

    write_text_pdf(
        tdir / "reference" / "onboarding_guide.pdf",
        [
            [
                "New Technician Onboarding Guide",
                "Safety Equipment",
                "All incoming field service staff at Example Ltd must collect protective gear.",
                "| EQ-01 | Insulated Gloves | 2 | 6 months |",
                "| EQ-02 | Safety Eyewear | 2 | 12 months |",
                "| EQ-03 | Arc-Rated Jacket | 1 | 12 months |",
                "| EQ-04 | Lockout Padlock Kit | 1 | 6 months |",
                "System Access",
                "Submit ticket form SYS-ACCESS-10 through the Helpdesk Coordinator.",
                "First-Week Checklist",
                "1. Complete the 90-minute warehouse hazard walkthrough.",
                "2. Verify calibration tags on assigned multimeter kit.",
                "3. Shadow Senior Technician on two scheduled preventative inspections.",
            ]
        ],
    )


def gen_05(base: Path) -> None:
    tdir = base / "doc" / "05_meeting_minutes_action_items"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "inputs" / "raw_notes.txt").write_text(
        "Operations Weekly Sync - 2026-02-11 09:30 UTC - Room C-102\n"
        "Present: Operations Lead, Procurement Officer, Quality Engineer, Warehouse Supervisor\n\n"
        "[09:34] Dock B inbound carrier window will shift to 07:00-11:00 starting 2026-03-01 (agreed).\n"
        "[09:42] Approved switching thermal barcode label stock to SKU-LBL-90 after zero-smudge test.\n"
        "[09:50] Weekly cycle counts for high-value bins will run every Thursday at 16:00 (agreed).\n"
        "[09:55] Tasks:\n"
        "  * ACT-01: Warehouse Supervisor to circulate revised Dock B carrier timetable by 2026-02-18.\n"
        "  * ACT-02: Procurement Officer to place initial 40-roll order for SKU-LBL-90 by 2026-02-20.\n"
        "  * ACT-03: Quality Engineer to update bin inspection checklist v3 by 2026-02-25.\n"
        "  * ACT-04: Operations Lead to review March staffing roster by 2026-02-27.\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Turn `raw_notes.txt` into formal meeting minutes saved as "
        "`operations_minutes_2026-02-11.docx` with sections `Meeting Details`, `Decisions`, and "
        "`Action Items`. Present `Action Items` as a four-column table (`ActionID`, `Description`, "
        "`OwnerRole`, `DueDate`) containing `ACT-01` through `ACT-04`.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Operations Weekly Sync — Meeting Minutes", level=0)
    doc.add_heading("Meeting Details", level=1)
    doc.add_paragraph(
        "Date: 2026-02-11 | Location: Room C-102 | Attendees: Operations Lead, Procurement "
        "Officer, Quality Engineer, Warehouse Supervisor"
    )
    doc.add_heading("Decisions", level=1)
    doc.add_paragraph("1. Shift Dock B inbound carrier window to 07:00-11:00 effective 2026-03-01.")
    doc.add_paragraph("2. Switch thermal barcode label stock to SKU-LBL-90.")
    doc.add_paragraph("3. Conduct weekly high-value bin cycle counts every Thursday at 16:00.")
    doc.add_heading("Action Items", level=1)
    add_table(
        doc,
        [
            ["ActionID", "Description", "OwnerRole", "DueDate"],
            [
                "ACT-01",
                "Circulate revised Dock B carrier timetable",
                "Warehouse Supervisor",
                "2026-02-18",
            ],
            [
                "ACT-02",
                "Place initial 40-roll order for SKU-LBL-90",
                "Procurement Officer",
                "2026-02-20",
            ],
            ["ACT-03", "Update bin inspection checklist v3", "Quality Engineer", "2026-02-25"],
            ["ACT-04", "Review March staffing roster", "Operations Lead", "2026-02-27"],
        ],
    )
    save_docx(doc, tdir / "reference" / "operations_minutes_2026-02-11.docx")


def gen_06(base: Path) -> None:
    tdir = base / "doc" / "06_invoice_docx_and_pdf_from_json"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    payload = {
        "invoice_id": "INV-8842",
        "issue_date": "2026-03-01",
        "payment_terms": "Net 30",
        "vendor": "Example Services Ltd",
        "bill_to": "Example Retail Group",
        "tax_rate_pct": 8,
        "items": [
            {
                "code": "SVC-10",
                "description": "Network Rack Cabling Audit",
                "qty": 12,
                "unit_price": 150.0,
            },
            {
                "code": "SVC-20",
                "description": "UPS Battery Replacement",
                "qty": 8,
                "unit_price": 225.0,
            },
            {
                "code": "SVC-30",
                "description": "Firewall Rulebase Review",
                "qty": 5,
                "unit_price": 310.0,
            },
            {
                "code": "SVC-40",
                "description": "Access Point Site Survey",
                "qty": 4,
                "unit_price": 175.0,
            },
            {
                "code": "SVC-50",
                "description": "After-Hours Cutover Support",
                "qty": 2,
                "unit_price": 200.0,
            },
        ],
    }
    (tdir / "inputs" / "order_INV-8842.json").write_text(
        json.dumps(payload, indent=2) + "\n", encoding="utf-8"
    )
    (tdir / "request.md").write_text(
        "Generate an itemized invoice from `order_INV-8842.json` and save it as both "
        "`invoice_INV-8842.docx` and `invoice_INV-8842.pdf`. Include invoice number, dates/terms "
        "(`Net 30`), vendor and client names, a line-item table with computed line totals, "
        "subtotal, 8% tax, and grand total.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Invoice INV-8842", level=0)
    doc.add_paragraph(
        "Vendor: Example Services Ltd | Bill To: Example Retail Group | Issue Date: 2026-03-01 | "
        "Terms: Net 30"
    )
    add_table(
        doc,
        [
            ["Code", "Description", "Qty", "UnitPrice", "LineTotal"],
            ["SVC-10", "Network Rack Cabling Audit", "12", "$150.00", "$1,800.00"],
            ["SVC-20", "UPS Battery Replacement", "8", "$225.00", "$1,800.00"],
            ["SVC-30", "Firewall Rulebase Review", "5", "$310.00", "$1,550.00"],
            ["SVC-40", "Access Point Site Survey", "4", "$175.00", "$700.00"],
            ["SVC-50", "After-Hours Cutover Support", "2", "$200.00", "$400.00"],
            ["", "", "", "Subtotal", "$6,250.00"],
            ["", "", "", "Tax (8%)", "$500.00"],
            ["", "", "", "Grand Total", "$6,750.00"],
        ],
    )
    save_docx(doc, tdir / "reference" / "invoice_INV-8842.docx")

    write_text_pdf(
        tdir / "reference" / "invoice_INV-8842.pdf",
        [
            [
                "Invoice INV-8842",
                "Vendor: Example Services Ltd | Bill To: Example Retail Group",
                "Issue Date: 2026-03-01 | Payment Terms: Net 30",
                "| SVC-10 | Network Rack Cabling Audit   | 12 | $150.00 | $1,800.00 |",
                "| SVC-20 | UPS Battery Replacement      |  8 | $225.00 | $1,800.00 |",
                "| SVC-30 | Firewall Rulebase Review     |  5 | $310.00 | $1,550.00 |",
                "| SVC-40 | Access Point Site Survey     |  4 | $175.00 |   $700.00 |",
                "| SVC-50 | After-Hours Cutover Support  |  2 | $200.00 |   $400.00 |",
                "Subtotal: $6,250.00",
                "Tax (8%): $500.00",
                "Grand Total: $6,750.00",
            ]
        ],
    )


def gen_07(base: Path) -> None:
    tdir = base / "doc" / "07_policy_redline_revision"
    v1 = new_docx()
    v1.add_heading("Employee Business Travel Policy — Version 1.0", level=0)
    v1.add_paragraph("Effective Date: 2025-01-01 | Policy Owner: Finance Analyst, Example Ltd")
    v1.add_heading("1. Advance Booking", level=1)
    v1.add_paragraph("Rail and air tickets must be booked at least 14 days in advance.")
    v1.add_heading("2. Reimbursement Caps", level=1)
    v1.add_paragraph(
        "Daily meals are capped at $55 per travel day. Standard hotel lodging is capped at $180 "
        "per night before local occupancy taxes. Personal vehicle mileage is reimbursed at "
        "$0.62 per km. Itemized receipts are mandatory for any expense over $25."
    )
    add_table(
        v1,
        [
            ["Category", "Limit"],
            ["Daily Meals", "$55"],
            ["Hotel Lodging (Nightly)", "$180"],
            ["Mileage Rate (per km)", "$0.62"],
            ["Receipt Threshold", "$25"],
        ],
    )
    v1.add_heading("3. Approval Workflow", level=1)
    v1.add_paragraph(
        "Claims must be submitted within 10 business days of return to Department Lead."
    )
    save_docx(v1, tdir / "inputs" / "travel_policy_v1.docx")

    (tdir / "inputs" / "amendments.txt").write_text(
        "Policy Revision Directives for Version 2.0:\n"
        "- Update header/version to Version 2.0 and Effective Date to 2026-04-01.\n"
        "- Raise Daily Meals cap from $55 to $70.\n"
        "- Raise Hotel Lodging nightly cap from $180 to $220.\n"
        "- Raise Mileage Rate from $0.62 per km to $0.68 per km.\n"
        "- Raise Receipt Threshold from $25 to $30.\n"
        "- Update both the prose paragraph and the summary table; keep Sections 1 and 3 unchanged.\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Apply every revision in `amendments.txt` to `travel_policy_v1.docx` (updating both the "
        "prose text and the reimbursement table while keeping unchanged sections intact) and save "
        "the updated policy as `travel_policy_v2.docx`.\n",
        encoding="utf-8",
    )

    v2 = new_docx()
    v2.add_heading("Employee Business Travel Policy — Version 2.0", level=0)
    v2.add_paragraph("Effective Date: 2026-04-01 | Policy Owner: Finance Analyst, Example Ltd")
    v2.add_heading("1. Advance Booking", level=1)
    v2.add_paragraph("Rail and air tickets must be booked at least 14 days in advance.")
    v2.add_heading("2. Reimbursement Caps", level=1)
    v2.add_paragraph(
        "Daily meals are capped at $70 per travel day. Standard hotel lodging is capped at $220 "
        "per night before local occupancy taxes. Personal vehicle mileage is reimbursed at "
        "$0.68 per km. Itemized receipts are mandatory for any expense over $30."
    )
    add_table(
        v2,
        [
            ["Category", "Limit"],
            ["Daily Meals", "$70"],
            ["Hotel Lodging (Nightly)", "$220"],
            ["Mileage Rate (per km)", "$0.68"],
            ["Receipt Threshold", "$30"],
        ],
    )
    v2.add_heading("3. Approval Workflow", level=1)
    v2.add_paragraph(
        "Claims must be submitted within 10 business days of return to Department Lead."
    )
    save_docx(v2, tdir / "reference" / "travel_policy_v2.docx")


def gen_08(base: Path) -> None:
    tdir = base / "doc" / "08_vendor_comparison_memo"
    (tdir / "inputs").mkdir(parents=True, exist_ok=True)
    (tdir / "inputs" / "quote_alpha.txt").write_text(
        "Supplier: Alpha Supply Ltd\nOrder Quantity: 500 scanner cradles\n"
        "Unit Price: $78.00\nOne-Time Setup Fee: $4,200\nAnnual Maintenance: $3,000\n"
        "Lead Time: 18 days\nWarranty: 24 months\n",
        encoding="utf-8",
    )
    (tdir / "inputs" / "quote_beta.txt").write_text(
        "Supplier: Beta Industrial Ltd\nOrder Quantity: 500 scanner cradles\n"
        "Unit Price: $74.00\nOne-Time Setup Fee: $3,500\nAnnual Maintenance: $3,000\n"
        "Lead Time: 14 days\nWarranty: 24 months\n",
        encoding="utf-8",
    )
    (tdir / "inputs" / "quote_gamma.txt").write_text(
        "Supplier: Gamma Components Ltd\nOrder Quantity: 500 scanner cradles\n"
        "Unit Price: $76.00\nOne-Time Setup Fee: $4,000\nAnnual Maintenance: $2,800\n"
        "Lead Time: 10 days\nWarranty: 18 months\n",
        encoding="utf-8",
    )
    (tdir / "request.md").write_text(
        "Read the three supplier quotes (`quote_alpha.txt`, `quote_beta.txt`, `quote_gamma.txt`) "
        "for 500 scanner cradles and write a procurement memo `procurement_memo.docx`. Include a "
        "comparison table with Unit Price, Setup Fee, Annual Maintenance, Year-1 Total Cost "
        "(`500 * UnitPrice + SetupFee + AnnualMaintenance`), Lead Time (days), and Warranty "
        "(months), plus a `Recommendation` section naming both the lowest Year-1 cost supplier "
        "and the fastest lead-time supplier.\n",
        encoding="utf-8",
    )
    doc = new_docx()
    doc.add_heading("Procurement Comparison Memo — 500 Scanner Cradles", level=0)
    doc.add_heading("Quote Comparison", level=1)
    add_table(
        doc,
        [
            [
                "Supplier",
                "UnitPrice",
                "SetupFee",
                "AnnualMaint",
                "Year1Total",
                "LeadTimeDays",
                "WarrantyMonths",
            ],
            ["Alpha Supply Ltd", "$78.00", "$4,200", "$3,000", "$46,200", "18", "24"],
            ["Beta Industrial Ltd", "$74.00", "$3,500", "$3,000", "$43,500", "14", "24"],
            ["Gamma Components Ltd", "$76.00", "$4,000", "$2,800", "$44,800", "10", "18"],
        ],
    )
    doc.add_heading("Recommendation", level=1)
    doc.add_paragraph(
        "Beta Industrial Ltd offers the lowest Year-1 total cost at $43,500 with a 24-month "
        "warranty, while Gamma Components Ltd provides the fastest lead time at 10 days ($44,800 "
        "Year-1 total). We recommend awarding the contract to Beta Industrial Ltd unless urgent "
        "10-day delivery is required."
    )
    save_docx(doc, tdir / "reference" / "procurement_memo.docx")


def generate_doc_a(base: Path) -> None:
    for fn in (gen_01, gen_02, gen_03, gen_04, gen_05, gen_06, gen_07, gen_08):
        fn(base)
