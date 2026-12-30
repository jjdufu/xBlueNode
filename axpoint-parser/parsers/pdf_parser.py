from __future__ import annotations

import io
import logging
import re
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from lxml import html as lxml_html
from pypdf import PdfReader

from parsers.base import ParseContext, ParseResult
from parsers.blocks import (
    extract_blocks_from_grid,
    render_markdown_table,
)
from parsers.staging import write_rows_to_staging
from schemas import ExtractedTable
from security import SidecarError
from settings import get_model_path, get_pdf_max_pages, is_ocr_enabled

logger = logging.getLogger(__name__)

_IMAGE_SUFFIXES = frozenset({".png", ".jpg", ".jpeg", ".tiff", ".tif"})
_VALID_PARSER_ENGINES = frozenset({"AUTO", "PYMUPDF", "MINERU", "DOCLING"})
_FORMULA_HINT_RE = re.compile(r"(\$\$|\\begin\{equation\}|\\frac\{|\\sum_|∑|∫|∂|√)")


@dataclass
class _PdfSpan:
    x: float
    y: float
    font_size: float
    text: str


@dataclass(frozen=True)
class _PdfInspection:
    total_pages: int
    pages_checked: int
    avg_chars_per_page: float
    text_coverage: float
    image_ratio: float
    has_formula_hints: bool

    @property
    def is_scanned_or_formula_dense(self) -> bool:
        return self.avg_chars_per_page < 40.0 or self.image_ratio >= 0.70 or self.has_formula_hints


def _group_spans_into_lines(spans: list[_PdfSpan], y_tol: float = 3.5) -> list[list[_PdfSpan]]:
    """Cluster PDF text spans into horizontal lines sorted top-to-bottom, left-to-right."""
    if not spans:
        return []
    sorted_by_y = sorted(spans, key=lambda s: (-s.y, s.x))
    lines: list[list[_PdfSpan]] = []
    current_line: list[_PdfSpan] = [sorted_by_y[0]]
    current_y = sorted_by_y[0].y

    for sp in sorted_by_y[1:]:
        if abs(sp.y - current_y) <= y_tol:
            current_line.append(sp)
        else:
            current_line.sort(key=lambda s: s.x)
            lines.append(current_line)
            current_line = [sp]
            current_y = sp.y
    current_line.sort(key=lambda s: s.x)
    lines.append(current_line)
    return lines


def _cluster_x_anchors(multi_lines: list[list[_PdfSpan]], x_tol: float = 24.0) -> list[float]:
    all_xs = sorted(sp.x for ln in multi_lines for sp in ln)
    anchors: list[float] = []
    for x in all_xs:
        if not anchors or abs(x - anchors[-1]) > x_tol:
            anchors.append(x)
        else:
            anchors[-1] = (anchors[-1] + x) / 2.0
    return anchors


def _extract_pypdf_page_layout(
    page: Any,
) -> tuple[list[str], list[list[list[str]]]]:
    """Extract ordered Markdown paragraphs/headings and multi-column tables from a pypdf page."""
    spans: list[_PdfSpan] = []

    def _visitor(
        text: str,
        _cm: list[float],
        tm: list[float],
        _font_dict: dict[str, Any] | None,
        font_size: float,
    ) -> None:
        cleaned = (text or "").strip()
        if cleaned:
            x = float(tm[4]) if len(tm) >= 6 else 0.0
            y = float(tm[5]) if len(tm) >= 6 else 0.0
            spans.append(_PdfSpan(x=x, y=y, font_size=float(font_size or 11.0), text=cleaned))

    try:
        page.extract_text(visitor_text=_visitor)
    except Exception:
        fallback_txt = (page.extract_text() or "").strip()
        return ([fallback_txt] if fallback_txt else []), []

    if not spans:
        return [], []

    lines = _group_spans_into_lines(spans)
    md_items: list[str] = []
    page_tables: list[list[list[str]]] = []

    idx = 0
    n_lines = len(lines)
    para_buf: list[str] = []

    def _flush_para() -> None:
        if para_buf:
            combined = para_buf[0]
            for nxt in para_buf[1:]:
                if (
                    combined
                    and nxt
                    and (
                        "\u4e00" <= combined[-1] <= "\u9fff"
                        or "\u4e00" <= nxt[0] <= "\u9fff"
                        or nxt[0] in "。，、；：？！）"
                    )
                ):
                    combined += nxt
                else:
                    combined += " " + nxt
            md_items.append(combined)
            para_buf.clear()

    while idx < n_lines:
        ln = lines[idx]
        if len(ln) >= 2:
            run_end = idx
            while run_end < n_lines and len(lines[run_end]) >= 2:
                run_end += 1
            if run_end - idx >= 3:
                _flush_para()
                tbl_lines = lines[idx:run_end]
                anchors = _cluster_x_anchors(tbl_lines)
                if len(anchors) >= 2:
                    grid: list[list[str]] = []
                    for t_ln in tbl_lines:
                        row_cells = [""] * len(anchors)
                        for sp in t_ln:
                            best_c = min(
                                range(len(anchors)),
                                key=lambda ci: abs(sp.x - anchors[ci]),
                            )
                            row_cells[best_c] = (
                                f"{row_cells[best_c]} {sp.text}".strip()
                                if row_cells[best_c]
                                else sp.text
                            )
                        grid.append(row_cells)
                    page_tables.append(grid)
                    idx = run_end
                    continue

        line_text = " ".join(sp.text for sp in ln).strip()
        max_fs = max(sp.font_size for sp in ln)
        if max_fs >= 15.0:
            _flush_para()
            lvl = "##" if max_fs >= 16.0 else "###"
            md_items.append(f"{lvl} {line_text}")
        else:
            para_buf.append(line_text)
        idx += 1

    _flush_para()
    return md_items, page_tables


def _inspect_pdf_layout(data: bytes, max_sample_pages: int = 10) -> _PdfInspection | None:
    """Inspect PDF text coverage, image density, and formula hints via PyMuPDF."""
    try:
        import pymupdf
    except ImportError:
        return None

    try:
        pymupdf_mod: Any = pymupdf
        doc: Any = pymupdf_mod.open(stream=data, filetype="pdf")
    except Exception as exc:
        raise SidecarError(422, "PARSE_MALFORMED", f"failed to parse PDF file: {exc}") from exc

    try:
        total_pages = int(len(doc))
        sample_count = min(total_pages, max_sample_pages)
        if sample_count <= 0:
            return _PdfInspection(
                total_pages=0,
                pages_checked=0,
                avg_chars_per_page=0.0,
                text_coverage=0.0,
                image_ratio=0.0,
                has_formula_hints=False,
            )

        total_chars = 0
        pages_with_text = 0
        pages_with_images = 0
        formula_found = False

        for i in range(sample_count):
            page: Any = doc.load_page(i)
            text = str(page.get_text("text") or "").strip()
            char_len = len(text)
            total_chars += char_len
            if char_len >= 20:
                pages_with_text += 1
            if not formula_found and _FORMULA_HINT_RE.search(text):
                formula_found = True
            if page.get_images(full=False):
                pages_with_images += 1

        return _PdfInspection(
            total_pages=total_pages,
            pages_checked=sample_count,
            avg_chars_per_page=total_chars / sample_count,
            text_coverage=pages_with_text / sample_count,
            image_ratio=pages_with_images / sample_count,
            has_formula_hints=formula_found,
        )
    finally:
        doc.close()


def _stage_table_grid(
    grid: list[list[str]],
    *,
    ctx: ParseContext,
    stem: str,
    page_num: int,
    table_idx: int,
    tables: list[ExtractedTable],
    md_sections: list[str],
    append_markdown: bool,
) -> None:
    """Validate table quality, normalize columns, and stage rows to Parquet."""
    cleaned_grid = [
        [str(cell).strip() if cell is not None else "" for cell in row]
        for row in grid
        if row
    ]
    if not cleaned_grid:
        return
    total_cells = sum(len(r) for r in cleaned_grid)
    empty_cells = sum(1 for r in cleaned_grid for c in r if not c)
    empty_ratio = (empty_cells / total_cells) if total_cells > 0 else 1.0
    if len(cleaned_grid) < 3 or empty_ratio > 0.40:
        ctx.add_warning(
            "TABLE_LOW_QUALITY",
            f"page {page_num} table {table_idx} excluded from table track "
            f"(rows={len(cleaned_grid)}, empty_ratio={empty_ratio:.2f})",
        )
        if append_markdown:
            md_sections.append(render_markdown_table(cleaned_grid, max_rows=50))
        return

    blocks = extract_blocks_from_grid(cleaned_grid)
    for blk in blocks:
        for orig, new in blk.renamed_columns:
            ctx.add_warning(
                "COLUMN_RENAMED",
                f"page {page_num} table {table_idx} column {orig!r} normalized to {new!r}",
            )
        ext = write_rows_to_staging(
            ctx,
            f"{stem}_p{page_num}_t{table_idx}",
            blk.headers,
            blk.data_rows,
            origin=f"page={page_num};table={table_idx}",
            header_rows=blk.header_rows,
            source_comments=blk.source_comments,
            already_normalized_cols=True,
        )
        tables.append(ext)
        if append_markdown:
            md_sections.append(render_markdown_table(blk.markdown_rows, max_rows=50))


def _extract_html_tables_to_grids(html_fragment: str) -> list[list[list[str]]]:
    """Parse HTML <table> blocks produced by MinerU into 2D string grids."""
    if "<table" not in html_fragment.lower():
        return []
    try:
        doc = lxml_html.fromstring(f"<div>{html_fragment}</div>")
    except Exception:
        return []
    grids: list[list[list[str]]] = []
    for tbl in doc.xpath(".//table"):
        grid: list[list[str]] = []
        for tr in tbl.xpath(".//tr"):
            cells = tr.xpath("./th|./td")
            row = [" ".join(str(c.text_content() or "").split()) for c in cells]
            if row:
                grid.append(row)
        if grid:
            grids.append(grid)
    return grids


class PdfAndImageParser:
    """Dual-tier parser for .pdf and raster images (.png/.jpg/.jpeg/.tiff)."""

    suffixes: tuple[str, ...] = (".pdf", ".png", ".jpg", ".jpeg", ".tiff", ".tif")

    def parse(self, data: bytes, ctx: ParseContext) -> ParseResult:
        suffix = Path(ctx.filename).suffix.lower()
        stem = Path(ctx.filename).stem or "document"
        is_img = suffix in _IMAGE_SUFFIXES

        engine_opt = ctx.options.get("parser_engine", "AUTO").strip().upper() or "AUTO"
        if engine_opt not in _VALID_PARSER_ENGINES:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"unsupported parser_engine {engine_opt!r}; "
                "expected one of AUTO, PYMUPDF, MINERU, DOCLING",
            )

        ocr_opt = ctx.options.get("ocr", "AUTO").strip().upper()
        ocr_allowed = is_ocr_enabled() and ocr_opt != "OFF"

        if is_img:
            return self._parse_image(
                data,
                suffix=suffix,
                stem=stem,
                ctx=ctx,
                engine_opt=engine_opt,
                ocr_allowed=ocr_allowed,
            )

        return self._parse_pdf(
            data,
            suffix=suffix,
            stem=stem,
            ctx=ctx,
            engine_opt=engine_opt,
            ocr_allowed=ocr_allowed,
        )

    def _parse_image(
        self,
        data: bytes,
        *,
        suffix: str,
        stem: str,
        ctx: ParseContext,
        engine_opt: str,
        ocr_allowed: bool,
    ) -> ParseResult:
        if engine_opt == "PYMUPDF":
            raise SidecarError(
                415,
                "UNSUPPORTED_FORMAT",
                "PYMUPDF engine requires a PDF document and cannot OCR raster images",
            )
        if engine_opt == "DOCLING":
            if not self._module_available("docling"):
                raise SidecarError(
                    501,
                    "ENGINE_NOT_INSTALLED",
                    "DOCLING parser engine is not installed in this deployment tier",
                )
            res = self._try_docling(
                data, suffix, stem, ctx, do_ocr=ocr_allowed, raise_on_error=True
            )
            if res is not None:
                return res
            raise SidecarError(502, "UPSTREAM_PARSER", "DOCLING failed to parse raster image")

        if engine_opt == "MINERU":
            if not self._module_available("mineru"):
                raise SidecarError(
                    501,
                    "ENGINE_NOT_INSTALLED",
                    "MINERU parser engine is not installed in this deployment tier",
                )
            res = self._try_mineru(data, suffix=suffix, stem=stem, ctx=ctx, raise_on_error=True)
            if res is not None:
                return res
            raise SidecarError(502, "UPSTREAM_PARSER", "MINERU failed to parse raster image")

        explicit_ocr_engine = ctx.options.get("ocr_engine", "").strip().upper()
        if ocr_allowed:
            docling_res = self._try_docling(
                data,
                suffix,
                stem,
                ctx,
                do_ocr=True,
                raise_on_error=(explicit_ocr_engine == "DOCLING"),
            )
            if docling_res is not None:
                return docling_res
            easy_res = self._try_easyocr_image(
                data,
                stem,
                ctx,
                raise_on_error=(explicit_ocr_engine == "EASYOCR"),
            )
            if easy_res is not None:
                return easy_res

        raise SidecarError(
            status_code=415,
            error_code="UNSUPPORTED_FORMAT",
            message="image OCR requires optional docling/easyocr models",
        )

    def _parse_pdf(
        self,
        data: bytes,
        *,
        suffix: str,
        stem: str,
        ctx: ParseContext,
        engine_opt: str,
        ocr_allowed: bool,
    ) -> ParseResult:
        if engine_opt == "PYMUPDF":
            if not (self._module_available("pymupdf") and self._module_available("pymupdf4llm")):
                raise SidecarError(
                    501,
                    "ENGINE_NOT_INSTALLED",
                    "PYMUPDF / pymupdf4llm parser engine is not installed",
                )
            return self._parse_with_pymupdf(
                data,
                stem=stem,
                ctx=ctx,
                ocr_opt=ctx.options.get("ocr", "AUTO").upper(),
            )

        if engine_opt == "DOCLING":
            if not self._module_available("docling"):
                raise SidecarError(
                    501,
                    "ENGINE_NOT_INSTALLED",
                    "DOCLING parser engine is not installed in this deployment tier",
                )
            docling_res = self._try_docling(
                data, suffix, stem, ctx, do_ocr=ocr_allowed, raise_on_error=True
            )
            if docling_res is None:
                raise SidecarError(502, "UPSTREAM_PARSER", "DOCLING failed to parse PDF document")
            return docling_res

        if engine_opt == "MINERU":
            if not self._module_available("mineru"):
                raise SidecarError(
                    501,
                    "ENGINE_NOT_INSTALLED",
                    "MINERU parser engine is not installed in this deployment tier",
                )
            mineru_res = self._try_mineru(
                data, suffix=suffix, stem=stem, ctx=ctx, raise_on_error=True
            )
            if mineru_res is None:
                raise SidecarError(502, "UPSTREAM_PARSER", "MINERU failed to parse PDF document")
            return mineru_res

        # AUTO routing: inspect PDF text coverage & image density via PyMuPDF
        explicit_ocr_engine = ctx.options.get("ocr_engine", "").strip().upper()
        inspection = _inspect_pdf_layout(data)
        if inspection is not None:
            if inspection.is_scanned_or_formula_dense and ocr_allowed:
                mineru_res = self._try_mineru_if_ready(
                    data,
                    suffix=suffix,
                    stem=stem,
                    ctx=ctx,
                    raise_on_error=(explicit_ocr_engine == "MINERU"),
                )
                if mineru_res is not None:
                    return mineru_res
                docling_res = self._try_docling(
                    data,
                    suffix,
                    stem,
                    ctx,
                    do_ocr=True,
                    raise_on_error=(explicit_ocr_engine == "DOCLING"),
                )
                if docling_res is not None:
                    return docling_res

            if self._module_available("pymupdf4llm"):
                return self._parse_with_pymupdf(
                    data,
                    stem=stem,
                    ctx=ctx,
                    ocr_opt=ctx.options.get("ocr", "AUTO").upper(),
                )

        if ocr_allowed:
            docling_res = self._try_docling(
                data,
                suffix,
                stem,
                ctx,
                do_ocr=True,
                raise_on_error=(explicit_ocr_engine == "DOCLING"),
            )
            if docling_res is not None:
                return docling_res

        return self._parse_with_pypdf(data, stem=stem, ctx=ctx)

    @staticmethod
    def _module_available(module_name: str) -> bool:
        try:
            __import__(module_name)
        except ImportError:
            return False
        return True

    def _parse_with_pymupdf(
        self,
        data: bytes,
        *,
        stem: str,
        ctx: ParseContext,
        ocr_opt: str,
    ) -> ParseResult:
        import pymupdf
        import pymupdf4llm

        try:
            pymupdf_mod: Any = pymupdf
            doc: Any = pymupdf_mod.open(stream=data, filetype="pdf")
        except Exception as exc:
            raise SidecarError(422, "PARSE_MALFORMED", f"failed to parse PDF file: {exc}") from exc

        try:
            max_pages = get_pdf_max_pages()
            total_pages = int(len(doc))
            pages_to_read = min(total_pages, max_pages)
            if total_pages > max_pages:
                ctx.add_warning(
                    "TRUNCATED_PAGES",
                    f"PDF has {total_pages} pages; truncated to first {max_pages} pages",
                )

            metadata = doc.metadata or {}
            meta_title = str(metadata.get("title") or "").strip()
            doc_title = meta_title or stem

            page_range = list(range(pages_to_read))
            md_chunks = pymupdf4llm.to_markdown(
                doc,
                pages=page_range,
                page_chunks=True,
                show_progress=False,
            )

            md_sections: list[str] = [f"# {doc_title}"]
            tables: list[ExtractedTable] = []
            any_text = False

            for idx in range(pages_to_read):
                p_num = idx + 1
                chunk_text = ""
                if idx < len(md_chunks) and isinstance(md_chunks[idx], dict):
                    chunk_text = str(md_chunks[idx].get("text") or "").strip()
                if chunk_text:
                    any_text = True
                    md_sections.append(f"<!-- page:{p_num} -->\n\n{chunk_text}")
                else:
                    md_sections.append(f"<!-- page:{p_num} -->")

                page: Any = doc.load_page(idx)
                try:
                    found = page.find_tables()
                    found_tables = list(getattr(found, "tables", []))
                except Exception:
                    found_tables = []

                for t_idx, tbl in enumerate(found_tables, start=1):
                    try:
                        raw_grid = tbl.extract()
                    except Exception:
                        continue
                    if not raw_grid:
                        continue
                    any_text = True
                    grid = [
                        [str(cell or "").strip() for cell in row]
                        for row in raw_grid
                        if row is not None
                    ]
                    _stage_table_grid(
                        grid,
                        ctx=ctx,
                        stem=stem,
                        page_num=p_num,
                        table_idx=t_idx,
                        tables=tables,
                        md_sections=md_sections,
                        append_markdown=False,
                    )

            if not any_text and ocr_opt != "OFF":
                ctx.add_warning(
                    "OCR_LOW_CONFIDENCE",
                    "no extractable text layer found in PDF and OCR is disabled or unavailable",
                )

            return ParseResult(
                title=doc_title,
                source_format="pdf",
                engine="pymupdf4llm",
                markdown="\n\n".join(md_sections),
                tables=tables,
            )
        finally:
            doc.close()

    def _parse_with_pypdf(
        self,
        data: bytes,
        *,
        stem: str,
        ctx: ParseContext,
    ) -> ParseResult:
        try:
            reader = PdfReader(io.BytesIO(data))
        except Exception as exc:
            raise SidecarError(422, "PARSE_MALFORMED", f"failed to parse PDF file: {exc}") from exc

        max_pages = get_pdf_max_pages()
        total_pages = len(reader.pages)
        pages_to_read = min(total_pages, max_pages)
        if total_pages > max_pages:
            ctx.add_warning(
                "TRUNCATED_PAGES",
                f"PDF has {total_pages} pages; truncated to first {max_pages} pages",
            )

        meta_title = ""
        if reader.metadata and getattr(reader.metadata, "title", None):
            meta_title = str(reader.metadata.title).strip()
        doc_title = meta_title or stem

        md_sections: list[str] = [f"# {doc_title}"]
        tables: list[ExtractedTable] = []
        any_text = False
        ocr_opt = ctx.options.get("ocr", "AUTO").upper()

        for p_idx in range(1, pages_to_read + 1):
            page = reader.pages[p_idx - 1]
            p_md_items, p_tables = _extract_pypdf_page_layout(page)
            if p_md_items or p_tables:
                any_text = True
            md_sections.extend(p_md_items)

            for t_idx, grid in enumerate(p_tables, start=1):
                _stage_table_grid(
                    grid,
                    ctx=ctx,
                    stem=stem,
                    page_num=p_idx,
                    table_idx=t_idx,
                    tables=tables,
                    md_sections=md_sections,
                    append_markdown=True,
                )

        if not any_text and ocr_opt != "OFF":
            ctx.add_warning(
                "OCR_LOW_CONFIDENCE",
                "no extractable text layer found in PDF and OCR is disabled or unavailable",
            )

        return ParseResult(
            title=doc_title,
            source_format="pdf",
            engine="pypdf",
            markdown="\n\n".join(md_sections),
            tables=tables,
        )

    def _try_mineru_if_ready(
        self,
        data: bytes,
        *,
        suffix: str,
        stem: str,
        ctx: ParseContext,
        raise_on_error: bool = False,
    ) -> ParseResult | None:
        model_root = get_model_path() / "mineru"
        if not model_root.is_dir():
            return None
        return self._try_mineru(
            data, suffix=suffix, stem=stem, ctx=ctx, raise_on_error=raise_on_error
        )

    def _try_mineru(
        self,
        data: bytes,
        *,
        suffix: str,
        stem: str,
        ctx: ParseContext,
        raise_on_error: bool = False,
    ) -> ParseResult | None:
        try:
            from mineru.cli.common import do_parse
        except ImportError:
            return None

        try:
            max_pages = get_pdf_max_pages()
            with tempfile.TemporaryDirectory() as tmp_str:
                out_dir = Path(tmp_str)
                do_parse(
                    output_dir=str(out_dir),
                    pdf_file_names=[stem],
                    pdf_bytes_list=[data],
                    p_lang_list=["ch"],
                    backend="pipeline",
                    parse_method="auto",
                    formula_enable=True,
                    table_enable=True,
                    f_draw_layout_bbox=False,
                    f_draw_span_bbox=False,
                    f_dump_md=True,
                    f_dump_middle_json=False,
                    f_dump_model_output=False,
                    f_dump_orig_pdf=False,
                    f_dump_content_list=False,
                    start_page_id=0,
                    end_page_id=max(0, max_pages - 1),
                )
                md_files = sorted(out_dir.rglob("*.md"))
                if not md_files:
                    logger.warning("MinerU produced no markdown output for %s", ctx.filename)
                    ctx.add_warning("OCR_LOW_CONFIDENCE", "MINERU produced no markdown output")
                    if raise_on_error:
                        raise SidecarError(502, "UPSTREAM_PARSER", "MINERU produced no output")
                    return None
                md_text = md_files[0].read_text(encoding="utf-8", errors="replace").strip()

            tables: list[ExtractedTable] = []
            md_sections = [md_text] if md_text else [f"# {stem}"]
            for t_idx, grid in enumerate(_extract_html_tables_to_grids(md_text), start=1):
                _stage_table_grid(
                    grid,
                    ctx=ctx,
                    stem=stem,
                    page_num=1,
                    table_idx=t_idx,
                    tables=tables,
                    md_sections=md_sections,
                    append_markdown=False,
                )

            return ParseResult(
                title=stem,
                source_format="image" if suffix in _IMAGE_SUFFIXES else "pdf",
                engine="mineru",
                markdown="\n\n".join(md_sections),
                tables=tables,
            )
        except SidecarError:
            raise
        except Exception as exc:
            logger.warning("MinerU OCR/parse failed for %s: %s", ctx.filename, exc)
            ctx.add_warning("OCR_LOW_CONFIDENCE", f"MINERU failed: {exc}")
            if raise_on_error:
                raise SidecarError(
                    502, "UPSTREAM_PARSER", f"MINERU failed to parse document: {exc}"
                ) from exc
            return None

    def _try_docling(
        self,
        data: bytes,
        suffix: str,
        stem: str,
        ctx: ParseContext,
        *,
        do_ocr: bool,
        raise_on_error: bool = False,
    ) -> ParseResult | None:
        try:
            from docling.datamodel.base_models import InputFormat
            from docling.datamodel.pipeline_options import EasyOcrOptions, PdfPipelineOptions
            from docling.document_converter import (
                DocumentConverter,
                ImageFormatOption,
                PdfFormatOption,
            )
        except ImportError:
            return None

        try:
            model_root = get_model_path()
            easyocr_dir = model_root / "easyocr"
            doc2md_dir = model_root / "doc2md"
            easyocr_opts = EasyOcrOptions()
            if easyocr_dir.is_dir():
                easyocr_opts.model_storage_directory = str(easyocr_dir)

            pdf_opts = PdfPipelineOptions(
                artifacts_path=str(doc2md_dir) if doc2md_dir.is_dir() else None
            )
            pdf_opts.ocr_options = easyocr_opts
            pdf_opts.do_ocr = do_ocr
            pdf_opts.do_table_structure = True

            converter = DocumentConverter(
                format_options={
                    InputFormat.PDF: PdfFormatOption(pipeline_options=pdf_opts),
                    InputFormat.IMAGE: ImageFormatOption(pipeline_options=pdf_opts),
                }
            )
            with tempfile.NamedTemporaryFile(suffix=suffix, delete=True) as tmp:
                tmp.write(data)
                tmp.flush()
                conv = converter.convert(tmp.name)
                md_text = str(conv.document.export_to_markdown())

            tables: list[ExtractedTable] = []
            for t_idx, doc_tbl in enumerate(getattr(conv.document, "tables", []), start=1):
                try:
                    pd_df = doc_tbl.export_to_dataframe()
                    grid = [
                        [str(c) for c in pd_df.columns],
                        *[[str(c or "") for c in row] for row in pd_df.values.tolist()],
                    ]
                except Exception:
                    continue
                _stage_table_grid(
                    grid,
                    ctx=ctx,
                    stem=stem,
                    page_num=1,
                    table_idx=t_idx,
                    tables=tables,
                    md_sections=[],
                    append_markdown=False,
                )

            return ParseResult(
                title=stem,
                source_format="image" if suffix in _IMAGE_SUFFIXES else "pdf",
                engine="docling",
                markdown=md_text,
                tables=tables,
            )
        except SidecarError:
            raise
        except Exception as exc:
            logger.warning("Docling OCR/parse failed for %s: %s", ctx.filename, exc)
            ctx.add_warning("OCR_LOW_CONFIDENCE", f"DOCLING failed: {exc}")
            if raise_on_error:
                raise SidecarError(
                    502, "UPSTREAM_PARSER", f"DOCLING failed to parse document: {exc}"
                ) from exc
            return None

    def _try_easyocr_image(
        self,
        data: bytes,
        stem: str,
        ctx: ParseContext,
        *,
        raise_on_error: bool = False,
    ) -> ParseResult | None:
        try:
            import easyocr
        except ImportError:
            return None

        try:
            model_root = get_model_path() / "easyocr"
            kwargs: dict[str, Any] = {"gpu": False, "verbose": False}
            if model_root.is_dir():
                kwargs["model_storage_directory"] = str(model_root)
                kwargs["download_enabled"] = False
            reader = easyocr.Reader(["ch_sim", "en"], **kwargs)
            results = reader.readtext(data)
            texts: list[str] = []
            confs: list[float] = []
            for _bbox, txt, conf in results:
                if txt and str(txt).strip():
                    texts.append(str(txt).strip())
                    confs.append(float(conf))
            if confs and (sum(confs) / len(confs)) < 0.60:
                ctx.add_warning(
                    "OCR_LOW_CONFIDENCE",
                    f"average OCR confidence {sum(confs) / len(confs):.2f} < 0.60",
                )
            md = f"# {stem}\n\n" + "\n".join(texts)
            return ParseResult(
                title=stem,
                source_format="image",
                engine="easyocr",
                markdown=md,
                tables=[],
            )
        except SidecarError:
            raise
        except Exception as exc:
            logger.warning("EasyOCR failed for %s: %s", ctx.filename, exc)
            ctx.add_warning("OCR_LOW_CONFIDENCE", f"EASYOCR failed: {exc}")
            if raise_on_error:
                raise SidecarError(
                    502, "UPSTREAM_PARSER", f"EASYOCR failed to parse image: {exc}"
                ) from exc
            return None
