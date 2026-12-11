import React from "react";
import { flexRender } from "@tanstack/react-table";
import type { RowData, Table } from "@tanstack/react-table";

export interface AdminTableProps<TData extends RowData> {
  table: Table<TData>;
  className: string;
  /** The row shown when the table has no rows (its own colSpan and copy). */
  emptyRow: React.ReactNode;
  /** Extra class for a column's head and body cells, keyed by column id. */
  columnClassName?: (columnId: string) => string | undefined;
}

/** The admin tables' shared shell: header row plus body rows, or the
 *  caller's empty row when the row model is empty. */
export function AdminTable<TData extends RowData>({
  table,
  className,
  emptyRow,
  columnClassName,
}: AdminTableProps<TData>): React.JSX.Element {
  const rows = table.getRowModel().rows;
  return (
    <table className={className}>
      <thead>
        {table.getHeaderGroups().map((headerGroup) => (
          <tr key={headerGroup.id}>
            {headerGroup.headers.map((header) => (
              <th key={header.id} scope="col" className={columnClassName?.(header.column.id)}>
                {flexRender(header.column.columnDef.header, header.getContext())}
              </th>
            ))}
          </tr>
        ))}
      </thead>
      <tbody>
        {rows.length ? (
          rows.map((row) => (
            <tr key={row.id}>
              {row.getVisibleCells().map((cell) => (
                <td key={cell.id} className={columnClassName?.(cell.column.id)}>
                  {flexRender(cell.column.columnDef.cell, cell.getContext())}
                </td>
              ))}
            </tr>
          ))
        ) : (
          emptyRow
        )}
      </tbody>
    </table>
  );
}
