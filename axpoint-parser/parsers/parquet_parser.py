from __future__ import annotations

import shutil
import tempfile
from pathlib import Path

import polars as pl
import pyarrow.parquet as pq

from parsers.base import ParseContext, ParseResult
from parsers.blocks import normalize_column_names, normalize_table_name, render_markdown_table
from parsers.profiler import profile_polars_df
from schemas import ExtractedTable
from security import SidecarError


class ParquetParser:
    """Zero-re-encode Apache Parquet file parser supporting multi-GB streaming staging."""

    suffixes: tuple[str, ...] = (".parquet", ".pq")

    def parse(self, data: bytes, ctx: ParseContext) -> ParseResult:
        with tempfile.NamedTemporaryFile(suffix=".parquet", delete=True) as tmp:
            tmp.write(data)
            tmp.flush()
            return self.parse_path(Path(tmp.name), ctx)

    def parse_path(self, path: Path, ctx: ParseContext) -> ParseResult:
        stem = Path(ctx.filename).stem or "table"
        table_name = normalize_table_name(stem, ctx.used_table_names)
        try:
            pq_file = pq.ParquetFile(path)
            total_rows = int(pq_file.metadata.num_rows)
            raw_cols = list(pq_file.schema_arrow.names)
        except Exception as exc:
            raise SidecarError(
                422, "PARSE_MALFORMED", f"invalid Parquet file {ctx.filename!r}: {exc}"
            ) from exc

        norm_cols, comments, renamed = normalize_column_names(raw_cols)
        for orig, new in renamed:
            ctx.add_warning("COLUMN_RENAMED", f"column {orig!r} normalized to {new!r}")

        sample_df = pl.read_parquet(path, n_rows=100_000)
        if norm_cols != raw_cols and len(norm_cols) == len(sample_df.columns):
            sample_df = sample_df.rename(dict(zip(sample_df.columns, norm_cols, strict=True)))

        profiles = profile_polars_df(
            sample_df,
            timezone_str=ctx.timezone,
            source_comments=comments,
        )
        preview_rows = [sample_df.columns, *[list(r) for r in sample_df.head(20).iter_rows()]]
        md_preview = render_markdown_table(preview_rows, max_rows=20)
        rel_path = f"tenants/{ctx.tenant_id}/staging/{ctx.parse_id}/{table_name}.parquet"

        if ctx.write_staging:
            ctx.staging_dir.mkdir(parents=True, exist_ok=True)
            out_pq = ctx.staging_dir / f"{table_name}.parquet"
            if norm_cols == raw_cols:
                shutil.copy2(path, out_pq)
            else:
                import duckdb

                con = duckdb.connect()
                try:
                    src_q = "'" + str(path).replace("'", "''") + "'"
                    dst_q = "'" + str(out_pq).replace("'", "''") + "'"
                    proj = ", ".join(
                        f'"{orig.replace(chr(34), chr(34) * 2)}" AS '
                        f'"{new.replace(chr(34), chr(34) * 2)}"'
                        for orig, new in zip(raw_cols, norm_cols, strict=True)
                    )
                    con.execute(
                        f"COPY (SELECT {proj} FROM read_parquet({src_q})) "
                        f"TO {dst_q} (FORMAT PARQUET, COMPRESSION ZSTD)"
                    )
                finally:
                    con.close()

        extracted = ExtractedTable(
            table_name=table_name,
            origin="parquet=1",
            row_count=total_rows,
            staging_path=rel_path,
            columns=profiles,
            header_rows=1,
        )
        col_summary = ", ".join(f"`{c.name}` ({c.data_type})" for c in profiles)
        md = (
            f"# {stem}\n\n"
            f"- **文件名**：`{ctx.filename}`\n"
            f"- **行数**：{total_rows}\n"
            f"- **列清单**：{col_summary}\n\n"
            f"{md_preview}"
        )
        return ParseResult(
            title=stem,
            source_format="parquet",
            engine="parquet-direct",
            markdown=md,
            tables=[extracted],
        )
