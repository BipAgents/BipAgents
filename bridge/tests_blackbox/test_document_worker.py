"""Document previews in the release reader, including eager parsers under the Linux worker's memory cap."""
import signal
import subprocess
import sys
import zipfile
from io import BytesIO

import pytest

from bbkit.bridge import cli_command
from test_family_agent_files import REL, XLSX, XLSX_PARTS, office


def worker(fmt, data, *, exits=(0,)):
    result = subprocess.run([*cli_command(), "--read-document", fmt], input=data, capture_output=True,
                            env={}, timeout=25, check=False)
    assert result.returncode in exits, (result.returncode, result.stderr[:200])
    if result.returncode:
        assert not result.stdout
    return result.stdout.decode()


def compressed(parts):
    buffer = BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, content in parts.items():
            archive.writestr(name, content)
    return buffer.getvalue()


def workbook(rows, columns, sheets=1, start=1, extra=None):
    parts = XLSX_PARTS.copy()
    book = "xl/workbook.xml"
    rels = "xl/_rels/workbook.xml.rels"
    # Omitted cell references are consecutive within each row.
    cells = "<c><v>7</v></c>" * (columns - 1)
    body = "".join(f'<row r="{r}"><c><v>{r}</v></c>{cells}</row>' for r in range(start, start + rows))
    for n in range(1, sheets + 1):
        parts[f"xl/worksheets/sheet{n}.xml"] = f"<worksheet><sheetData>{body}</sheetData></worksheet>"
        if n > 1:
            parts[book] = parts[book].replace(
                "</sheets>", f'<sheet name="Month{n}" sheetId="{n}" r:id="rId{n}"/></sheets>')
            parts[rels] = parts[rels].replace("</Relationships>", f'<Relationship Id="rId{n}" Type="{REL}/worksheet" '
                                             f'Target="worksheets/sheet{n}.xml"/></Relationships>')
    return compressed({**parts, **(extra or {})})


@pytest.mark.parametrize("rows,columns,sheets", [(2000, 10, 1), (2001, 3, 1), (5000, 6, 1), (2001, 3, 2),
                                                (2000, 12, 12), (2000, 130, 1)])
def test_spreadsheet_returns_the_prefix(rows, columns, sheets):
    text = worker("xlsx", workbook(rows, columns, sheets))
    lines = [line for line in text.splitlines() if line and not line.startswith(("---", "["))]
    cells = sheets * min(rows, 2000) * columns
    assert sum(len(line.split("\t")) for line in lines) == min(250_000, cells)
    # read in part: it says so (30/12: a total made from the first 2000 rows passed for the sheet's)
    assert ("[This sheet goes on" in text) == (rows > 2000 or cells > 250_000)
    assert all(int(line.split("\t")[0]) == i % 2000 + 1 for i, line in enumerate(lines))


def test_first_filled_row_and_workbook_contents_determine_the_preview():
    assert worker("xlsx", workbook(10, 1, start=3001)).splitlines()[1:11] == [str(i) for i in range(3001, 3011)]
    for fmt in ["xls", "ods"]:
        assert "Cotisation\t120" in worker(fmt, XLSX)


def test_an_unreadable_sheet_does_not_hide_the_data():
    parts = XLSX_PARTS.copy()
    book = "xl/workbook.xml"
    rels = "xl/_rels/workbook.xml.rels"
    parts[book] = parts[book].replace("<sheets>", '<sheets><sheet name="Chart" sheetId="2" r:id="rId2"/>')
    parts[rels] = parts[rels].replace("</Relationships>", f'<Relationship Id="rId2" Type="{REL}/chartsheet" '
                                     'Target="chartsheets/chart.xml"/></Relationships>')
    for extra in [{}, {"xl/chartsheets/chart.xml": "<chartsheet><sheetViews/></chartsheet>"}]:
        assert worker("xlsx", office({**parts, **extra})).strip() == "--- Budget ---\nCotisation\t120"


def test_media_is_not_part_of_the_text_budget_and_input_matches_the_upload_limit():
    doc = {"word/document.xml": "<document><p><t>Report</t></p></document>"}
    picture = bytes(40 << 20)
    assert "Report" in worker("docx", compressed({**doc, "word/media/image.emf": picture}))
    assert "10\t7\t7" in worker("xlsx", workbook(10, 3, extra={"xl/media/image.bmp": picture}))
    stored = office({**doc, "word/media/image.bmp": picture})
    assert "Report" in worker("docx", stored)
    worker("docx", bytes((50 << 20) + 1), exits=(2,))


def test_expanded_text_and_repeated_values_still_stop_the_worker():
    worker("docx", compressed({"word/document.xml": b"x" * (33 << 20)}), exits=(2,))
    parts = XLSX_PARTS.copy()
    parts["xl/sharedStrings.xml"] = "<sst><si><t>" + "x" * 8192 + "</t></si></sst>"
    parts["xl/worksheets/sheet1.xml"] = ('<worksheet><sheetData><row>' + '<c t="s"><v>0</v></c>' * 1100
                                         + '</row></sheetData></worksheet>')
    for fmt in ["xlsx", "xls"]:
        worker(fmt, compressed(parts), exits=(2,))
    worker("xls", compressed({**XLSX_PARTS, "xl/sharedStrings.xml": b"x" * (33 << 20)}), exits=(2,))


@pytest.mark.skipif(sys.platform != "linux", reason="requires the Linux worker's address space limit")
@pytest.mark.parametrize("rows", [2000, 1_000_000])
def test_ods_repetitions_stop_in_the_worker(rows):
    content = ('<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x">'
               '<office:body><office:spreadsheet><table:table table:name="Sheet">'
               f'<table:table-row table:number-rows-repeated="{rows}">'
               '<table:table-cell table:number-columns-repeated="16000" office:value-type="string">'
               '<text:p>x</text:p></table:table-cell></table:table-row></table:table>'
               '</office:spreadsheet></office:body></office:document-content>')
    parts = {"mimetype": "application/vnd.oasis.opendocument.spreadsheet", "content.xml": content,
             "META-INF/manifest.xml": '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>'}
    assert "x\tx" in worker("ods", compressed({**parts, "content.xml": content.replace(f'"{rows}"', '"1"')}))
    worker("ods", compressed(parts), exits=(1, 2, -signal.SIGABRT))
