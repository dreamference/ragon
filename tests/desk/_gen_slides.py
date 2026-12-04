"""Fixture generator for the fifteen slides desk tasks (inputs, requests, reference decks)."""

from __future__ import annotations

import csv
from pathlib import Path
from typing import Any

import docx
import openpyxl
from PIL import Image, ImageDraw
from pptx import Presentation
from pptx.chart.data import CategoryChartData
from pptx.enum.chart import XL_CHART_TYPE
from pptx.util import Inches, Pt

Spec = dict[str, Any]

RAG_FILL = {"Green": "00B050", "Amber": "FFC000", "Red": "FF0000"}


def title_slide(title: str, sub: str = "", notes: str = "") -> Spec:
    return {"kind": "title", "title": title, "sub": sub, "notes": notes}


def bullet_slide(title: str, bullets: list[str], notes: str = "") -> Spec:
    return {"kind": "bullets", "title": title, "bullets": bullets, "notes": notes}


def _fill_table(slide: Any, rows: list[list[Any]]) -> None:
    shape = slide.shapes.add_table(
        len(rows), len(rows[0]), Inches(0.5), Inches(1.8), Inches(9), Inches(0.5 * len(rows))
    )
    for r, row in enumerate(rows):
        for c, val in enumerate(row):
            cell = shape.table.cell(r, c)
            cell.text = str(val)
            for run in (run for para in cell.text_frame.paragraphs for run in para.runs):
                run.font.size = Pt(14)


def _fill_chart(slide: Any, spec: Spec) -> None:
    data = CategoryChartData()
    data.categories = spec["categories"]
    for name, vals in spec["series"]:
        data.add_series(name, vals)
    slide.shapes.add_chart(
        XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(0.7), Inches(1.8), Inches(8.6), Inches(5), data
    )


def _fill_slide(slide: Any, spec: Spec) -> None:
    kind = spec["kind"]
    slide.shapes.title.text = spec["title"]
    if kind in ("title", "section"):
        slide.placeholders[1].text = spec.get("sub", "")
    elif kind == "bullets":
        body = slide.placeholders[1].text_frame
        body.text = spec["bullets"][0]
        for line in spec["bullets"][1:]:
            body.add_paragraph().text = line
    elif kind == "table":
        _fill_table(slide, spec["rows"])
    elif kind == "chart":
        _fill_chart(slide, spec)
    if spec.get("notes"):
        slide.notes_slide.notes_text_frame.text = spec["notes"]


def _add_footer(slide: Any, footer: tuple[str, str]) -> None:
    fbox = slide.shapes.add_textbox(Inches(0.5), Inches(6.9), Inches(6), Inches(0.4))
    fbox.name = "Footer Text"
    fbox.text_frame.text = footer[0]
    dbox = slide.shapes.add_textbox(Inches(7.5), Inches(6.9), Inches(2), Inches(0.4))
    dbox.name = "Date Text"
    dbox.text_frame.text = footer[1]


def build_deck(
    specs: list[Spec],
    path: Path,
    logo: Path | None = None,
    footer: tuple[str, str] | None = None,
) -> None:
    """Write a deck of ``specs`` to ``path`` (default template, optional logo and footer)."""
    prs = Presentation()
    for spec in specs:
        layout = {"title": 0, "bullets": 1, "section": 2}.get(spec["kind"], 5)
        slide = prs.slides.add_slide(prs.slide_layouts[layout])
        _fill_slide(slide, spec)
        if logo is not None:
            slide.shapes.add_picture(str(logo), Inches(8.2), Inches(0.1), Inches(1.6))
        if footer is not None:
            _add_footer(slide, footer)
    path.parent.mkdir(parents=True, exist_ok=True)
    prs.save(str(path))


def make_logo(path: Path, label: str, rgb: tuple[int, int, int]) -> None:
    img = Image.new("RGB", (240, 90), rgb)
    draw = ImageDraw.Draw(img)
    draw.rectangle((6, 6, 233, 83), outline=(255, 255, 255), width=3)
    draw.text((30, 36), label, fill=(255, 255, 255))
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, format="PNG")


def write_csv(path: Path, rows: list[list[Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as fh:
        csv.writer(fh, lineterminator="\n").writerows(rows)


def write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def save_xlsx(wb: openpyxl.Workbook, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    wb.properties.created = wb.properties.modified = __import__("datetime").datetime(2026, 1, 1)
    wb.save(str(path))


def gen_01(base: Path) -> None:
    t = base / "slides" / "01_deck_from_meeting_notes"
    write_text(
        t / "inputs" / "meeting_notes.md",
        "# Warehouse Operations Weekly Meeting\n\nDate: 11 March 2026, Wednesday\n\n"
        "## Safety\n- 2 near-miss reports this week, both in the loading bay\n"
        "- Forklift refresher training booked for 24 March\n\n"
        "## Throughput\n- 9,400 pallets shipped, up from 8,700 last week\n"
        "- Dock 4 was closed for half a day for repairs\n\n"
        "## Staffing\n- 3 temporary drivers start on Monday\n"
        "- Night shift still short by 2 pickers\n\n"
        "## Budget\n- Overtime is $18,500 over plan for the quarter\n"
        "- Finance will review the agency rates\n\n"
        "## Next Actions\n- Order replacement scanners by 20 March\n"
        "- Operations lead to share the new dock schedule\n",
    )
    write_text(
        t / "request.md",
        "Please turn `meeting_notes.md` into a 6 slide PowerPoint called `ops_meeting.pptx`: "
        "a title slide, then one slide each for Safety, Throughput, Staffing, Budget and "
        "Next Actions, with the points from the notes as bullets.\n",
    )
    build_deck(
        [
            title_slide("Warehouse Operations Weekly Meeting", "11 March 2026"),
            bullet_slide(
                "Safety",
                [
                    "2 near-miss reports this week, both in the loading bay",
                    "Forklift refresher training booked for 24 March",
                ],
            ),
            bullet_slide(
                "Throughput",
                [
                    "9,400 pallets shipped, up from 8,700 last week",
                    "Dock 4 was closed for half a day for repairs",
                ],
            ),
            bullet_slide(
                "Staffing",
                ["3 temporary drivers start on Monday", "Night shift still short by 2 pickers"],
            ),
            bullet_slide(
                "Budget",
                [
                    "Overtime is $18,500 over plan for the quarter",
                    "Finance will review the agency rates",
                ],
            ),
            bullet_slide(
                "Next Actions",
                [
                    "Order replacement scanners by 20 March",
                    "Operations lead to share the new dock schedule",
                ],
            ),
        ],
        t / "reference" / "ops_meeting.pptx",
    )


ONBOARDING = [
    ("Welcome", ["Who we are", "What the first week looks like"]),
    ("Your First Week", ["Monday: induction", "Tuesday: shadowing", "Friday: check-in"]),
    ("IT Accounts and Access", ["Email and chat", "Badge and door access"]),
    ("Safety Basics", ["Fire exits", "Reporting a hazard"]),
    ("Who to Ask", ["Your buddy", "The HR desk", "The IT help desk"]),
]
ONBOARDING_NOTES = [
    "Welcome the group and mention the 9 a.m. start time on day one.",
    "Remind everyone that the Friday check-in is with their line manager.",
    "Tell people the IT help desk resets passwords within 30 minutes.",
    "Walk through the nearest fire exit and the assembly point in the car park.",
    "Close by handing out the contact card with the help desk extension 4410 printed on it.",
]


def gen_02(base: Path) -> None:
    t = base / "slides" / "02_add_speaker_notes"
    specs = [bullet_slide(a, b) for a, b in ONBOARDING]
    build_deck(specs, t / "inputs" / "onboarding.pptx")
    write_text(
        t / "inputs" / "speaker_notes.md",
        "# Speaker notes, one block per slide in order\n\n"
        + "\n".join(
            f"## Slide {i + 1}: {ONBOARDING[i][0]}\n{n}\n" for i, n in enumerate(ONBOARDING_NOTES)
        ),
    )
    write_text(
        t / "request.md",
        "Here is the onboarding deck and the speaker notes in `speaker_notes.md`. Please put "
        "each block into the notes of the matching slide and save the result as "
        "`onboarding_with_notes.pptx`. Keep the slides as they are.\n",
    )
    build_deck(
        [bullet_slide(a, b, ONBOARDING_NOTES[i]) for i, (a, b) in enumerate(ONBOARDING)],
        t / "reference" / "onboarding_with_notes.pptx",
    )


LOGO_SLIDES = [
    ("Q1 Plan", ["Launch two products", "Hire four engineers"]),
    ("Customers", ["120 active accounts", "Renewal rate 91%"]),
    ("Roadmap", ["March: beta", "June: general release"]),
    ("Thank You", ["Questions are welcome"]),
]


def gen_03(base: Path) -> None:
    t = base / "slides" / "03_replace_logo_every_slide"
    make_logo(t / "inputs" / "old_logo.png", "OLD LOGO", (30, 60, 160))
    make_logo(t / "inputs" / "new_logo.png", "EXAMPLE NEW", (20, 140, 70))
    specs = [bullet_slide(a, b) for a, b in LOGO_SLIDES]
    build_deck(specs, t / "inputs" / "brand_deck.pptx", logo=t / "inputs" / "old_logo.png")
    write_text(
        t / "request.md",
        "The logo has changed. In `brand_deck.pptx` the old logo is in the top right corner of "
        "every slide; please swap it for `new_logo.png` on every slide and save the deck as "
        "`brand_deck_new.pptx`. Don't change any text.\n",
    )
    build_deck(specs, t / "reference" / "brand_deck_new.pptx", logo=t / "inputs" / "new_logo.png")


OUTLINE = [
    (
        "Why We Are Doing This",
        [
            "Orders arrive in three different formats",
            "Manual entry costs 20 hours a week",
            "Errors reach customers",
        ],
    ),
    (
        "Scope",
        [
            "Order intake for all regions",
            "Reporting for finance",
            "Not included: the invoicing system",
        ],
    ),
    ("Timeline", ["Design in April", "Build in May and June", "Go-live in July"]),
    ("Team and Roles", ["Project manager", "Two analysts", "One finance reviewer"]),
    ("Risks", ["Key staff on leave in summer", "Late data from regional offices"]),
    ("Next Steps", ["Approve the budget", "Name the project sponsor", "Book the kickoff meeting"]),
]


def gen_04(base: Path) -> None:
    t = base / "slides" / "04_deck_from_docx_outline"
    d = docx.Document()
    d.add_heading("Order Intake Project: Outline", level=0)
    for head, items in OUTLINE:
        d.add_heading(head, level=1)
        for item in items:
            d.add_paragraph(item, style="List Bullet")
    (t / "inputs").mkdir(parents=True, exist_ok=True)
    d.save(str(t / "inputs" / "outline.docx"))
    write_text(
        t / "request.md",
        "Make a PowerPoint from the outline in `outline.docx`: one slide for every main "
        "heading (Heading 1) with the bullets under it, in the same order and no extra title "
        "slide. Save it as `kickoff_deck.pptx`.\n",
    )
    build_deck([bullet_slide(a, b) for a, b in OUTLINE], t / "reference" / "kickoff_deck.pptx")


RESULTS = [
    ["Region", "Revenue", "Costs"],
    ["North", 124000, 87000],
    ["South", 98000, 71000],
    ["East", 143500, 96200],
    ["West", 87250, 70100],
    ["Online", 61000, 38900],
]


def gen_05(base: Path) -> None:
    t = base / "slides" / "05_quarterly_results_table_csv"
    write_csv(t / "inputs" / "q3_results.csv", RESULTS)
    write_text(
        t / "request.md",
        "Build a short deck `q3_results.pptx` from `q3_results.csv`: a title slide, then one "
        "slide with a table of every region showing revenue, costs and profit (revenue minus "
        "costs), and a Total row at the bottom.\n",
    )
    rows: list[list[Any]] = [["Region", "Revenue", "Costs", "Profit"]]
    for name, rev, cost in RESULTS[1:]:
        rows.append([name, f"${rev:,}", f"${cost:,}", f"${rev - cost:,}"])
    rows.append(["Total", "$513,750", "$363,200", "$150,550"])
    build_deck(
        [
            title_slide("Q3 Results", "Example Ltd"),
            {"kind": "table", "title": "Results by Region", "rows": rows},
        ],
        t / "reference" / "q3_results.pptx",
    )


SALES = [
    ("Jan", 120, 95),
    ("Feb", 135, 102),
    ("Mar", 150, 110),
    ("Apr", 142, 125),
    ("May", 168, 131),
    ("Jun", 175, 149),
]


def gen_06(base: Path) -> None:
    t = base / "slides" / "06_native_chart_from_xlsx"
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "Sales"
    ws.append(["Month", "North", "South"])
    for row in SALES:
        ws.append(list(row))
    save_xlsx(wb, t / "inputs" / "monthly_sales.xlsx")
    write_text(
        t / "request.md",
        "Take the numbers in `monthly_sales.xlsx` and make a two slide deck "
        "`sales_chart.pptx`: a title slide and a slide with a real PowerPoint chart (not a "
        "picture) showing North and South units for each month.\n",
    )
    build_deck(
        [
            title_slide("Monthly Unit Sales", "January to June"),
            {
                "kind": "chart",
                "title": "Units Sold by Month",
                "categories": [r[0] for r in SALES],
                "series": [("North", [r[1] for r in SALES]), ("South", [r[2] for r in SALES])],
            },
        ],
        t / "reference" / "sales_chart.pptx",
    )


REVIEW = [
    ("Q3 Review", ["Prepared for the leadership team"], "Open with the one-line summary."),
    ("Highlights", ["Revenue up 8%", "Two new regions"], "Mention the new regions."),
    ("Draft Risks", ["Supplier delays (unverified)"], "Not ready."),
    ("Sales by Region", ["North strongest", "West recovering"], "Show the regional split."),
    ("Appendix: Old Pricing", ["2024 price list"], "Obsolete."),
    ("Customer Wins", ["Three enterprise contracts"], "Name the sponsors."),
    ("Hiring Plan", ["Five roles open", "Two offers made"], "Ask for approvals."),
    ("Next Steps", ["Finalise budget", "Plan Q4 offsite"], "Close with owners."),
]
REVIEW_ORDER = [
    "Q3 Review",
    "Highlights",
    "Customer Wins",
    "Sales by Region",
    "Hiring Plan",
    "Next Steps",
]


def gen_07(base: Path) -> None:
    t = base / "slides" / "07_reorder_and_delete_slides"
    build_deck([bullet_slide(a, b, n) for a, b, n in REVIEW], t / "inputs" / "review_deck.pptx")
    write_text(
        t / "inputs" / "agenda.md",
        "# Meeting agenda\n\nPresent the slides in this order:\n\n"
        + "".join(f"{i + 1}. {n}\n" for i, n in enumerate(REVIEW_ORDER))
        + "\nThe two slides not on the list, Draft Risks and Appendix: Old Pricing, "
        "should be removed.\n",
    )
    write_text(
        t / "request.md",
        "Please put the slides in `review_deck.pptx` in the order given in `agenda.md` and "
        "delete the two slides the agenda says to drop. Save it as `review_final.pptx` and "
        "keep the speaker notes of the slides that remain.\n",
    )
    by = {a: (a, b, n) for a, b, n in REVIEW}
    build_deck(
        [bullet_slide(*by[name]) for name in REVIEW_ORDER], t / "reference" / "review_final.pptx"
    )


SALES_DECK = [
    bullet_slide("Sales Update", ["Quarter at a glance", "Prepared by the sales lead"]),
    bullet_slide("Pipeline", ["42 open deals", "Value $2.1M"]),
    bullet_slide("Wins", ["Five new accounts", "One upsell"]),
]
SUPPORT_DECK = [
    bullet_slide("Support Update", ["Quarter at a glance", "Prepared by the support lead"]),
    bullet_slide("Ticket Volumes", ["1,840 tickets", "Down 6%"]),
    bullet_slide("Satisfaction", ["Score 4.6 of 5", "Top request: faster replies"]),
]


def gen_08(base: Path) -> None:
    t = base / "slides" / "08_merge_two_decks_section_title"
    build_deck(SALES_DECK, t / "inputs" / "sales_deck.pptx")
    build_deck(SUPPORT_DECK, t / "inputs" / "support_deck.pptx")
    write_text(
        t / "request.md",
        "Combine `sales_deck.pptx` and `support_deck.pptx` into one deck `combined_update.pptx`, "
        "sales first. Between the two parts add a section title slide that says Customer "
        "Support.\n",
    )
    build_deck(
        [*SALES_DECK, {"kind": "section", "title": "Customer Support", "sub": ""}, *SUPPORT_DECK],
        t / "reference" / "combined_update.pptx",
    )


def kpi_specs(new: bool) -> list[Spec]:
    rev, cust, churn = ("$1.35M", "362", "3.6%") if new else ("$1.20M", "340", "4.1%")
    tickets, resp, sat = ("877", "4.6", "93%") if new else ("812", "5.2", "91%")
    return [
        title_slide("Q2 KPI Review", "Example Ltd"),
        bullet_slide(
            "Headline Numbers",
            [
                f"Revenue: {rev}",
                f"Active customers: {cust}",
                f"Churn rate: {churn}",
                "Headcount: 58",
            ],
        ),
        {
            "kind": "table",
            "title": "Support",
            "rows": [
                ["Metric", "Value"],
                ["Tickets closed", tickets],
                ["Average response (hours)", resp],
                ["Satisfaction", sat],
            ],
        },
    ]


def gen_09(base: Path) -> None:
    t = base / "slides" / "09_update_figures_from_sheet"
    build_deck(kpi_specs(False), t / "inputs" / "kpi_deck.pptx")
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.title = "New figures"
    ws.append(["Metric", "New value"])
    for row in [
        ("Revenue (USD millions)", 1.35),
        ("Active customers", 362),
        ("Churn rate (%)", 3.6),
        ("Headcount", 58),
        ("Tickets closed", 877),
        ("Average response (hours)", 4.6),
        ("Satisfaction (%)", 93),
    ]:
        ws.append(list(row))
    save_xlsx(wb, t / "inputs" / "new_figures.xlsx")
    write_text(
        t / "request.md",
        "The numbers in `kpi_deck.pptx` are out of date. Update every figure from "
        "`new_figures.xlsx` (keep the same style, such as $ and %) and save the deck as "
        "`kpi_deck_updated.pptx`. Leave anything that did not change.\n",
    )
    build_deck(kpi_specs(True), t / "reference" / "kpi_deck_updated.pptx")


SOP_STEPS = [
    (
        "Check",
        "Check the delivery note against the purchase order",
        ["Match the order number", "Match the supplier name"],
    ),
    (
        "Inspect",
        "Inspect the pallets for damage before signing",
        ["Look for crushed corners", "Photograph any damage"],
    ),
    (
        "Count",
        "Count the cartons and compare with the note",
        ["Count every pallet layer", "Note the totals"],
    ),
    (
        "Record",
        "Record any shortage or damage on the delivery note",
        ["Write it on the driver's copy", "Get the driver's signature"],
    ),
    (
        "Scan",
        "Scan each pallet into the stock system",
        ["Use the handheld scanner", "Confirm the location label"],
    ),
    ("Move", "Move pallets to the put-away area", ["Use the powered truck", "Keep aisles clear"]),
    (
        "File",
        "File the signed note in the receiving folder",
        ["Same day filing", "Scan a copy for finance"],
    ),
]


def gen_10(base: Path) -> None:
    t = base / "slides" / "10_sop_training_deck"
    lines = [
        "# SOP-12: Receiving a Delivery",
        "",
        "Owner: Warehouse Manager. Applies to all inbound deliveries.",
        "",
        "## Steps",
        "",
    ]
    for i, (_, text, details) in enumerate(SOP_STEPS, 1):
        lines.append(f"{i}. {text}.")
        lines.extend(f"   - {d}." for d in details)
    write_text(t / "inputs" / "sop_receiving.md", "\n".join(lines) + "\n")
    write_text(
        t / "request.md",
        "Turn the procedure in `sop_receiving.md` into a training deck `receiving_training.pptx`. "
        "One slide per step, in order, each with a clear title and no more than 3 short "
        "bullets. A title slide at the start is fine.\n",
    )
    specs: list[Spec] = [title_slide("Receiving a Delivery", "Training for new warehouse staff")]
    for i, (_, text, details) in enumerate(SOP_STEPS, 1):
        specs.append(bullet_slide(f"Step {i}: {text}", details))
    build_deck(specs, t / "reference" / "receiving_training.pptx")


def gen_11(base: Path) -> None:
    t = base / "slides" / "11_one_slide_report_summary"
    d = docx.Document()
    d.add_heading("Annual Operations Report 2025", level=0)
    d.add_heading("Overview", level=1)
    d.add_paragraph(
        "Example Ltd had a steady year. Total revenue grew 12% to $8.4 million, driven mainly "
        "by repeat orders from existing customers."
    )
    d.add_heading("Operations", level=1)
    d.add_paragraph(
        "The company opened 3 new distribution sites during the year, which cut average "
        "delivery time from four days to two. The warehouse team also moved to a single "
        "stock system."
    )
    d.add_heading("Customers", level=1)
    d.add_paragraph(
        "Customer complaints fell by 18% compared with 2024. The support team now answers "
        "most requests on the same day."
    )
    d.add_heading("Outlook", level=1)
    d.add_paragraph(
        "The board expects moderate growth in 2026 and plans to hire in logistics and "
        "customer support. Capital spending will stay close to the 2025 level."
    )
    (t / "inputs").mkdir(parents=True, exist_ok=True)
    d.save(str(t / "inputs" / "annual_report.docx"))
    write_text(
        t / "request.md",
        "Summarise `annual_report.docx` on a single slide for the board, saved as "
        "`report_summary.pptx`. Keep it short, with the key figures: revenue, new sites and "
        "complaints.\n",
    )
    build_deck(
        [
            bullet_slide(
                "Annual Report 2025: Summary",
                [
                    "Revenue grew 12% to $8.4 million",
                    "3 new distribution sites; delivery time down from 4 days to 2",
                    "Complaints fell 18% versus 2024",
                    "Outlook: moderate growth, hiring in logistics and support",
                ],
            )
        ],
        t / "reference" / "report_summary.pptx",
    )


def gen_12(base: Path) -> None:
    t = base / "slides" / "12_swap_footer_and_date"
    old = ("Example Ltd | Confidential", "12 March 2026")
    new = ("Example Ltd | Internal use", "15 June 2026")
    specs = [
        title_slide("Annual Planning", "Draft"),
        bullet_slide("Goals", ["Grow repeat sales", "Cut delivery time"]),
        bullet_slide("Budget", ["Capital: flat", "Hiring: 6 roles"]),
        bullet_slide("Risks", ["Supplier delays", "Key person cover"]),
        bullet_slide("Decisions Needed", ["Approve budget", "Pick the pilot site"]),
    ]
    build_deck(specs, t / "inputs" / "planning_deck.pptx", footer=old)
    write_text(
        t / "request.md",
        "The footer on every slide of `planning_deck.pptx` says Example Ltd | Confidential "
        "with the date 12 March 2026. Change the footer to Example Ltd | Internal use and "
        "the date to 15 June 2026 on all slides, and save as `planning_deck_updated.pptx`.\n",
    )
    build_deck(specs, t / "reference" / "planning_deck_updated.pptx", footer=new)


PROJECTS = [
    ["Project", "Owner", "Status", "Comment"],
    ["Website Refresh", "Marketing Lead", "Green", "On track for May"],
    ["Order Intake", "Operations Lead", "Amber", "Data from two regions late"],
    ["Warehouse Move", "Facilities Manager", "Red", "Lease dispute unresolved"],
    ["Payroll Upgrade", "Finance Lead", "Green", "Testing complete"],
    ["Staff Portal", "HR Lead", "Amber", "Vendor change request"],
    ["Fleet Tracking", "Transport Lead", "Green", "Pilot running"],
]


def gen_13(base: Path) -> None:
    t = base / "slides" / "13_project_status_rag_table"
    write_csv(t / "inputs" / "projects.csv", PROJECTS)
    write_text(
        t / "request.md",
        "Make a project status deck `project_status.pptx` from `projects.csv`: a title slide "
        "and a slide with a table of all projects with their owner, status and comment. "
        "Colour the status cell green, amber or red to match the status.\n",
    )
    t_path = t / "reference" / "project_status.pptx"
    build_deck(
        [
            title_slide("Project Status", "Portfolio review"),
            {"kind": "table", "title": "Status by Project", "rows": PROJECTS},
        ],
        t_path,
    )
    from pptx.dml.color import RGBColor

    prs = Presentation(str(t_path))
    table = next(s for s in prs.slides[1].shapes if s.has_table).table
    for r in range(1, len(PROJECTS)):
        cell = table.cell(r, 2)
        cell.fill.solid()
        cell.fill.fore_color.rgb = RGBColor.from_string(RAG_FILL[PROJECTS[r][2]])
    prs.save(str(t_path))


DATES = [
    ("20 May 2026", "Go-live"),
    ("2 March 2026", "Kickoff"),
    ("14 April 2026", "Design sign-off"),
    ("30 March 2026", "Requirements approved"),
    ("17 June 2026", "Post-launch review"),
    ("11 May 2026", "User testing complete"),
]
DATES_SORTED = [
    ("2 March 2026", "Kickoff"),
    ("30 March 2026", "Requirements approved"),
    ("14 April 2026", "Design sign-off"),
    ("11 May 2026", "User testing complete"),
    ("20 May 2026", "Go-live"),
    ("17 June 2026", "Post-launch review"),
]


def gen_14(base: Path) -> None:
    t = base / "slides" / "14_agenda_and_timeline_slides"
    write_text(
        t / "inputs" / "key_dates.md",
        "# Key dates for the intake project\n\n" + "".join(f"- {d}: {n}\n" for d, n in DATES),
    )
    write_text(
        t / "request.md",
        "From the dates in `key_dates.md` make `project_timeline.pptx`: an Agenda slide that "
        "lists the milestones, and a Timeline slide that shows each date with its milestone "
        "in date order, earliest first. Write dates in full, like 2 March 2026, with day, month name and year.\n",
    )
    prs = Presentation()
    s = prs.slides.add_slide(prs.slide_layouts[1])
    s.shapes.title.text = "Agenda"
    body = s.placeholders[1].text_frame
    body.text = DATES_SORTED[0][1]
    for _, n in DATES_SORTED[1:]:
        body.add_paragraph().text = n
    s = prs.slides.add_slide(prs.slide_layouts[5])
    s.shapes.title.text = "Timeline"
    for i, (d, n) in enumerate(DATES_SORTED):
        box = s.shapes.add_textbox(Inches(0.3 + 1.55 * i), Inches(3), Inches(1.5), Inches(1.4))
        box.text_frame.word_wrap = True
        box.text_frame.text = d
        box.text_frame.add_paragraph().text = n
    (t / "reference").mkdir(parents=True, exist_ok=True)
    prs.save(str(t / "reference" / "project_timeline.pptx"))


TOWN = [
    bullet_slide("Welcome", ["Thanks for joining", "Agenda for the hour"]),
    bullet_slide("Year in Review", ["Three new sites", "Safety record improved"]),
    bullet_slide("Results", ["Revenue up 12%", "Costs flat"]),
    bullet_slide("Plans for 2027", ["Hire in logistics", "New stock system"]),
    bullet_slide("Recognition", ["Team of the year", "Long service awards"]),
    bullet_slide("Closing Thoughts", ["Thank you all"]),
    bullet_slide("Q&A: Pay and Benefits", ["Review is in January", "Pension match unchanged"]),
    bullet_slide("Q&A: Remote Work", ["Two days a week at home", "Core hours 10 to 3"]),
    bullet_slide("Q&A: Office Move", ["Move date in October", "Parking will be larger"]),
]


def gen_15(base: Path) -> None:
    t = base / "slides" / "15_split_qa_into_separate_file"
    build_deck(TOWN, t / "inputs" / "town_hall.pptx")
    write_text(
        t / "request.md",
        "In `town_hall.pptx` the last slides are the Q&A part. Please split the deck in two: "
        "`town_hall_main.pptx` with everything before the Q&A, and `town_hall_qa.pptx` with "
        "only the Q&A slides, each in their original order.\n",
    )
    build_deck(TOWN[:6], t / "reference" / "town_hall_main.pptx")
    build_deck(TOWN[6:], t / "reference" / "town_hall_qa.pptx")


def generate_slides(base: Path) -> None:
    """Write the fifteen slides task folders (inputs, request, reference) below ``base/slides``.

    Args:
        base: The ``tests/desk`` folder (or any folder to build the set in).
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
