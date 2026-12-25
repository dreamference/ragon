import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import {
  compareNullableNumber,
  compareText,
  nextSort,
  paginateRows,
  SortHeader,
  sortRows,
  TableToolbar,
} from "./TableToolbar";

describe("F14 shared TableToolbar and helpers", () => {
  it("toggles sort direction, sorts stably, and keeps missing numeric values last", () => {
    const first = nextSort(undefined, "lastUse", "desc");
    expect(first).toEqual({ column: "lastUse", direction: "desc" });
    expect(nextSort(first, "lastUse", "desc")).toEqual({ column: "lastUse", direction: "asc" });
    expect(nextSort(first, "name", "asc")).toEqual({ column: "name", direction: "asc" });

    const items = [
      { name: "node-10", lastUse: null },
      { name: "node-2", lastUse: 100 },
      { name: "node-1", lastUse: 300 },
    ];
    const byName = sortRows(items, { column: "name", direction: "asc" }, {
      name: (a, b, dir) => compareText(a.name, b.name, dir),
    });
    expect(byName.map(item => item.name)).toEqual(["node-1", "node-2", "node-10"]);

    const byUseAsc = sortRows(items, { column: "lastUse", direction: "asc" }, {
      lastUse: (a, b, dir) => compareNullableNumber(a.lastUse, b.lastUse, dir),
    });
    expect(byUseAsc.map(item => item.name)).toEqual(["node-2", "node-1", "node-10"]);

    const byUseDesc = sortRows(items, { column: "lastUse", direction: "desc" }, {
      lastUse: (a, b, dir) => compareNullableNumber(a.lastUse, b.lastUse, dir),
    });
    expect(byUseDesc.map(item => item.name)).toEqual(["node-1", "node-2", "node-10"]);
  });

  it("clamps page numbers when filters narrow a long list", () => {
    const rows = Array.from({ length: 55 }, (_, i) => i + 1);
    const page2 = paginateRows(rows, 2, 50);
    expect(page2).toEqual({
      pageRows: [51, 52, 53, 54, 55],
      currentPage: 2,
      totalPages: 2,
      startIndex: 51,
      endIndex: 55,
    });
    const narrowed = paginateRows([1, 2], 2, 50);
    expect(narrowed).toEqual({
      pageRows: [1, 2],
      currentPage: 1,
      totalPages: 1,
      startIndex: 1,
      endIndex: 2,
    });
  });

  it("renders scoped filter, clear-filters, pager, aria-sort headers, and omits bulk controls when unsupported", () => {
    const plain = render(
      h(TableToolbar, {
        controlPrefix: "sample",
        ariaLabel: "Sample controls",
        filterLabel: "Filter items",
        search: "gpu",
        onSearch: () => {},
        isFiltered: true,
        onClearFilters: () => {},
        countText: "Showing 1–25 of 40 items",
        currentPage: 1,
        totalPages: 2,
        onPage: () => {},
      }),
    );
    expect(plain).toContain('data-admin-control="sample.filter"');
    expect(plain).toContain('data-admin-control="sample.clear-filters"');
    expect(plain).toContain("Page 1 of 2");
    expect(plain).not.toContain('data-admin-control="sample.bulk"');

    const withBulk = render(
      h(TableToolbar, {
        controlPrefix: "fleet",
        ariaLabel: "Fleet controls",
        filterLabel: "Search nodes",
        search: "",
        onSearch: () => {},
        countText: "Showing 10 of 10 nodes",
        selection: {
          summary: "3 of 10 fleet nodes selected",
          hasSelection: true,
          onClearSelection: () => {},
          actions: h("button", { type: "button" }, "Run on 3 selected nodes"),
        },
      }),
    );
    expect(withBulk).toContain('data-admin-control="fleet.bulk"');
    expect(withBulk).toContain("3 of 10 fleet nodes selected");
    expect(withBulk).toContain("Clear selection");

    const headers = render(
      h("table", null, h("thead", null, h("tr", null,
        h(SortHeader, { column: "name", label: "Name", sort: { column: "name", direction: "asc" }, onSort: () => {}, controlPrefix: "sample" }),
        h(SortHeader, { column: "role", label: "Role", sort: { column: "name", direction: "asc" }, onSort: () => {}, controlPrefix: "sample" }),
      ))),
    );
    expect(headers).toContain('aria-sort="ascending"');
    expect(headers).toContain('aria-sort="none"');
  });
});
