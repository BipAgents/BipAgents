"""A payment card's number given in a secure-field card is never kept nor handed back (card-guards, 14/11).

On 14/11 Alex's agent (Vie, his own test card, pharmaciedesdrakkars.com) could not get the vault's card fill to work on
the shop's payment page; it then asked him for the card's number through a secure-field card (`ask_secret`) and typed
it into the form itself. The tool still says never to ask for it; whatever the words of the request (no list of words
since 1.3.3), the number itself is refused when it is given."""
import json
from concurrent.futures import ThreadPoolExecutor

from bbkit.common import AUTH
from test_connectors import cards, rpc, setup, text, tool, wait_card, TOOLS

PANIER = "« Cart ready »"


def test_a_cards_number_given_in_a_secure_field_card_is_never_kept(bridges, fakes):
    bridge, _, _ = setup(bridges, fakes)
    description = next(t for t in rpc(bridge, TOOLS, "tools/list")["tools"] if t["name"] == "ask_secret")["description"]
    assert "payment card" in description and "pay_with_card" in description and PANIER in description
    with ThreadPoolExecutor(1) as pool:
        call = pool.submit(tool, bridge, "ask_secret", {
            "name": "drakkars", "site": "pharmaciedesdrakkars.com", "kind": "password", "use": "browser",
            "identifier_label": "Numéro de ta carte bancaire", "reason": "Pour payer ta commande"})
        card = wait_card(bridge, "bip-secret-")
        url = f"/v1/vault/secrets/requests/{card['request_id']}"
        # a card's number given in it, as the value or the identifier: never kept, never handed back
        for given in ({"value": "4242 4242 4242 4242", "identifier": "camille@example.org"},
                      {"value": "Fake-Pa55word", "identifier": "4242424242424242"}):
            refused = bridge.post(url, headers=AUTH, json={"allow": True, **given})
            assert refused.status_code == 400 and "never kept" in refused.text, refused.text
        kept = bridge.post(url, headers=AUTH, json={"allow": True, "value": "Fake-Pa55word",
                                                    "identifier": "camille@example.org"})
        assert kept.status_code == 200, kept.text
        result = call.result(timeout=60)
    assert not result["isError"] and "4242" not in json.dumps(result), result
