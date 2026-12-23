import type { AskAnchor } from "./ask/anchors";
import type { ReactNode } from "react";
import { en } from "./english";

export type SortDirection = "asc" | "desc";

export interface SortState<K extends string = string> {
  column: K;
  direction: SortDirection;
}

export function nextSort<K extends string>(
  current: SortState<K> | undefined,
  column: K,
  defaultDirection: SortDirection = "asc",
): SortState<K> {
  if (current?.column === column) {
    return { column, direction: current.direction === "asc" ? "desc" : "asc" };
  }
  return { column, direction: defaultDirection };
}

export function compareText(a: string, b: string, direction: SortDirection): number {
  const diff = a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });
  return direction === "asc" ? diff : -diff;
}

export function compareNullableNumber(
  a: number | null | undefined,
  b: number | null | undefined,
  direction: SortDirection,
): number {
  const aValid = typeof a === "number" && Number.isFinite(a);
  const bValid = typeof b === "number" && Number.isFinite(b);
  if (!aValid && !bValid) return 0;
  if (!aValid) return 1;
  if (!bValid) return -1;
  return direction === "asc" ? a - b : b - a;
}

export function sortRows<T, K extends string>(
  rows: readonly T[],
  sort: SortState<K> | undefined,
  comparators: Partial<Record<K, (a: T, b: T, direction: SortDirection) => number>>,
): T[] {
  if (!sort) return [...rows];
  const comparator = comparators[sort.column];
  if (!comparator) return [...rows];
  return rows
    .map((item, index) => ({ item, index }))
    .sort((left, right) => {
      const diff = comparator(left.item, right.item, sort.direction);
      return diff !== 0 ? diff : left.index - right.index;
    })
    .map(entry => entry.item);
}

export interface PageSlice<T> {
  pageRows: T[];
  currentPage: number;
  totalPages: number;
  startIndex: number;
  endIndex: number;
}

export function paginateRows<T>(rows: readonly T[], page: number, pageSize: number): PageSlice<T> {
  const safeSize = Math.max(1, Math.trunc(pageSize));
  const totalPages = Math.max(1, Math.ceil(rows.length / safeSize));
  const currentPage = Math.min(Math.max(1, Math.trunc(page) || 1), totalPages);
  if (rows.length === 0) {
    return { pageRows: [], currentPage: 1, totalPages: 1, startIndex: 0, endIndex: 0 };
  }
  const offset = (currentPage - 1) * safeSize;
  const pageRows = rows.slice(offset, offset + safeSize);
  return {
    pageRows,
    currentPage,
    totalPages,
    startIndex: offset + 1,
    endIndex: offset + pageRows.length,
  };
}

export function SortHeader<K extends string>({
  column,
  label,
  sort,
  onSort,
  controlPrefix,
}: {
  column: K;
  label: string;
  sort?: SortState<K>;
  onSort(column: K): void;
  controlPrefix: string;
}) {
  const active = sort?.column === column;
  const ariaSort = active ? (sort.direction === "asc" ? "ascending" : "descending") : "none";
  const mark = active ? (sort.direction === "asc" ? en.sortedAscMark : en.sortedDescMark) : "";
  const nextAria = active && sort.direction === "asc" ? en.sortDescending(label) : en.sortAscending(label);
  return (
    <th scope="col" aria-sort={ariaSort}>
      <button
        type="button"
        data-admin-control={`${controlPrefix}.sort.${column}`}
        aria-label={nextAria}
        onClick={() => onSort(column)}
      >
        {label}
        {mark}
      </button>
    </th>
  );
}

export function TablePager({
  currentPage,
  totalPages,
  onPage,
  controlPrefix,
}: {
  currentPage: number;
  totalPages: number;
  onPage(page: number): void;
  controlPrefix: string;
}) {
  if (totalPages <= 1) return null;
  const pageLabel = en.pageOf(currentPage, totalPages);
  return (
    <div
      className="admin-fleet-actions admin-table-pager"
      role="navigation"
      aria-label={pageLabel}
      data-admin-control={`${controlPrefix}.pager`}
    >
      <button
        type="button"
        data-admin-control={`${controlPrefix}.prev-page`}
        disabled={currentPage <= 1}
        onClick={() => onPage(currentPage - 1)}
      >
        {en.previousPage}
      </button>
      <span>{pageLabel}</span>
      <button
        type="button"
        data-admin-control={`${controlPrefix}.next-page`}
        disabled={currentPage >= totalPages}
        onClick={() => onPage(currentPage + 1)}
      >
        {en.nextPage}
      </button>
    </div>
  );
}

export interface TableSelectionConfig {
  summary?: string;
  hasSelection?: boolean;
  onClearSelection?(): void;
  actions?: ReactNode;
}

export function TableToolbar({
  controlPrefix,
  ariaLabel,
  leading,
  filterLabel,
  filterPlaceholder,
  searchAnchor: anchor = {},
  search,
  onSearch,
  filters,
  isFiltered = false,
  onClearFilters,
  clearFiltersLabel,
  countText,
  currentPage,
  totalPages,
  onPage,
  selection,
}: {
  controlPrefix: string;
  ariaLabel: string;
  leading?: ReactNode;
  filterLabel: string;
  filterPlaceholder?: string;
  search: string;
  onSearch(next: string): void;
  /** The Ask anchor of the search box, when the page registers it as a control. */
  searchAnchor?: AskAnchor | Record<string, never>;
  filters?: ReactNode;
  isFiltered?: boolean;
  onClearFilters?(): void;
  clearFiltersLabel?: string;
  countText: string;
  currentPage?: number;
  totalPages?: number;
  onPage?(page: number): void;
  selection?: TableSelectionConfig;
}) {
  return (
    <section
      className="admin-dashboard-controls admin-table-toolbar"
      aria-label={ariaLabel}
      data-admin-control={`${controlPrefix}.toolbar`}
    >
      {leading}
      <label>
        {filterLabel}
        <input
          {...anchor}
          data-admin-control={`${controlPrefix}.filter`}
          aria-label={filterLabel}
          value={search}
          placeholder={filterPlaceholder}
          autoComplete="off"
          onChange={event => onSearch(event.target.value)}
        />
      </label>
      {filters}
      {isFiltered && onClearFilters && (
        <button
          type="button"
          data-admin-control={`${controlPrefix}.clear-filters`}
          onClick={onClearFilters}
        >
          {clearFiltersLabel ?? en.clearFilters}
        </button>
      )}
      <p data-admin-control={`${controlPrefix}.count`}>{countText}</p>
      {currentPage !== undefined && totalPages !== undefined && onPage && (
        <TablePager
          currentPage={currentPage}
          totalPages={totalPages}
          onPage={onPage}
          controlPrefix={controlPrefix}
        />
      )}
      {selection && (
        <div className="admin-fleet-actions" data-admin-control={`${controlPrefix}.bulk`}>
          {selection.summary && <p role="status">{selection.summary}</p>}
          {selection.hasSelection && selection.onClearSelection && (
            <button
              type="button"
              data-admin-control={`${controlPrefix}.clear-selection`}
              onClick={selection.onClearSelection}
            >
              {en.clearSelection}
            </button>
          )}
          {selection.actions}
        </div>
      )}
    </section>
  );
}
