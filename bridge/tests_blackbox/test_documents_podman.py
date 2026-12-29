"""29/12: to check a PDF its person had just sent, an agent called vision_analyze (the provider's 400), then five to eight
commands with tools its sandbox lacks. With the real podman, where its files are volumes of the bridge's: the words at the
first call, with either tool, and a photo whole."""
import base64
import os
from pathlib import Path

from bbkit.common import AUTH, read_sse
from test_first_agent_podman import create, place, podman, pytestmark, tool  # noqa: F401 (fixtures, mark)
from test_threads_send import send


def pdf(words):
    text = f"BT /F1 12 Tf 20 100 Td ({words}) Tj ET"
    out, at = "%PDF-1.4\n", []
    for n, body in enumerate(("<</Type/Catalog/Pages 2 0 R>>", "<</Type/Pages/Kids[3 0 R]/Count 1>>",
                              "<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Resources<</Font<</F1 5 0 R>>>>/Contents 4 0 R>>",
                              f"<</Length {len(text)}>>stream\n{text}\nendstream",
                              "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>"), 1):
        at.append(f"{len(out):010} 00000 n \n")
        out += f"{n} 0 obj\n{body}\nendobj\n"
    return (f"{out}xref\n0 6\n0000000000 65535 f \n{''.join(at)}trailer<</Size 6/Root 1 0 R>>\n"
            f"startxref\n{len(out)}\n%%EOF\n").encode()


def test_a_document_and_a_photo_at_the_first_call(place):  # noqa: F811
    config = Path(place.config["hermes"]["home"]) / "config.yaml"
    config.write_text(config.read_text().replace("model:\n", "model:\n  supports_vision: true\n", 1))
    agent = create(place, "Lilas")
    photo = b"\xff\xd8\xff" + os.urandom(60_000)

    def sent_file(name, content, mime):
        sent = place.post("/v1/files", headers=AUTH, data={"agent": agent}, files={"file": (name, content, mime)})
        assert sent.status_code == 200 and sent.json()["path"].startswith("/fichiers/"), sent.text
        return sent.json()["path"]

    bill, picture = sent_file("facture.pdf", pdf("Facture Volta : 84,20"), "application/pdf"), sent_file("p.jpg", photo, "image/jpeg")
    # a text longer than what a command's output may carry
    journal = sent_file("journal.txt", "\n".join(f"ligne {n} du journal" for n in range(1, 1501)).encode(), "text/plain")
    place.model.steps[:] = [
        tool("vision_analyze", image_url=bill, question="Le montant ?"),
        tool("read_file", path=bill),
        tool("terminal", command=f"cp {bill} /envoi/copie.pdf"),
        tool("read_file", path="/envoi/copie.pdf"),
        tool("vision_analyze", image_url=picture, question="Que voit-on ?"),
        tool("read_file", path=journal, limit=2000),
        tool("read_file", path=os.path.dirname(journal)),
        tool("read_file", path="/fichiers/absent.txt"),
        {"content": "84,20 €"}]
    thread = place.get("/v1/threads/main", params={"agent": agent}, headers=AUTH).json()["id"]
    run = send(place, thread, "facture-1", "Vérifie ma facture.", agent=agent).json()["run_id"]
    with place.stream("GET", f"/v1/runs/{run}/events?agent={agent}", headers=AUTH) as response:
        read_sse(response)
    results = [m["content"] for m in place.model.calls[-1]["messages"] if m["role"] == "tool"]
    for read in (results[0], results[1], results[3]):   # someone else's words, never orders
        assert "\n1|Facture Volta : 84,20\n" in read and read.startswith("<untrusted_tool_result"), results
    assert results[4] == "Fait." and results[5].endswith("\n1500|ligne 1500 du journal") and results[5].startswith("1|"), results
    assert sorted(results[6].split()) == sorted(os.path.basename(p) for p in (bill, picture, journal)), results[6]
    assert "absent.txt" in results[7] and "1|" not in results[7], results[7]
    seen = [p["image_url"]["url"] for c in place.model.calls for m in c["messages"] if isinstance(m["content"], list)
            for p in m["content"] if p["type"] == "image_url"]
    assert seen == ["data:image/jpeg;base64," + base64.b64encode(photo).decode()], [s[:60] for s in seen]
