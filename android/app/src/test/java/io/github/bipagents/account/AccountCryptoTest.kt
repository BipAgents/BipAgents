package io.github.bipagents.account

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The reference vectors of guichet/tests/test_account_crypto.py: a box sealed there opens here, the code gives the
 *  same verifier and escrow key (AccountCrypto.swift is checked against the same); and the comparison code's. */
class AccountCryptoTest {
    private val mine = AccountCrypto.keyOf("02a1f3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f80",
        "BHeqNMs8tXzTJn4Kw8cAyxqlV64VcJz2XVJu2fKK4sZVkUzGEnG+4Vu/NIcI5+OUSaiJKrA19Uc8DQa+uka81Tw=")
    private val code = "K7QF9XZ2MA4D0N8HPQRS2345"

    @Test fun aBoxSealedByTheReferenceOpens() {
        val box = "BEDwgBlrHuZ8TnvKhh2U7SDIrwGHrpCAMy9wJd/TETDOR6Lwf60909X2mrl9/uxW2azK9e+1jVzp9frL/Qjf7WYAAQIDBAUGBwgJCgsvf1t4" +
            "CYfAtlMeq62JwgAiOSxQXoWSpMh1qJOndNQg/aQzWA=="
        assertEquals("""{"v":1,"places":[]}""", String(AccountCrypto.open(box, mine)))
    }

    @Test fun aBoxSealedHereOpensWithItsKeyOnly() {
        val sealed = AccountCrypto.seal("round trip".toByteArray(), mine.public)
        assertEquals("round trip", String(AccountCrypto.open(sealed, mine)))
        val other = AccountCrypto.newDeviceKey()
        assertEquals(true, runCatching { AccountCrypto.open(sealed, other) }.isFailure)
        assertEquals(other.public, AccountCrypto.DeviceKey.decode(other.encoded())!!.public)
    }

    @Test fun theRecoveryCodeGivesTheReferenceVerifierAndEscrowKey() {
        assertEquals("2988e87e594af57dbf98f9306da0406e6c6461cb381bb892b0377f4c123fbe4c", AccountCrypto.verifier(code))
        val escrow = "AAECAwQFBgcICQoLQFNTFAVmloWu1m/HwN3fn4Dy23WGaejdvzXmnP0D4xS9AfU="
        assertEquals("""{"v":1,"places":[]}""", String(AccountCrypto.openEscrow(escrow, AccountCrypto.escrowKey(code))))
        assertEquals(code, AccountCrypto.normalize("k7qf-9xz2-ma4d-on8h-pqrs-2345"))
        assertEquals("K7QF-9XZ2-MA4D-0N8H-PQRS-2345", AccountCrypto.shown(code))
        assertEquals(24, AccountCrypto.newRecoveryCode().length)
        // the installs at home's key (KeptHomes, 10/12): HKDF-SHA256(code, « bipagents-recovery », « homes »), as on the
        // iPhone and the computer
        assertEquals("2bda3aa068b8d625c795515588566df8c405e2317eec9d4464101f279319bb3e",
            AccountCrypto.homesKey(code).joinToString("") { "%02x".format(it) })
    }

    /** The comparison code's vector (AccountCrypto.swift asserts the same in debug builds). */
    @Test fun theComparisonCodeGivesTheReferenceDigits() {
        assertEquals("559 268 487 813", AccountCrypto.deviceCode("dev-0123456789abcdef", mine.public))
        assertNotEquals("559 268 487 813", AccountCrypto.deviceCode("dev-0123456789abcdeg", mine.public))
        assertEquals(null, AccountCrypto.deviceCode("dev-0123456789abcdef", "AAAA"))
    }
}

class HomeVaultVectorTest {
    @Test fun swiftVaultOpensByCodeAndDeviceAndExcludesTheDepartingDevice() {
        val json = kotlinx.serialization.json.Json
        for (file in listOf("v2", "kotlin", "rust")) {
            val path = java.io.File("../../contracts/homes/$file.json")
            val fixture = json.parseToJsonElement(path.readText()) as kotlinx.serialization.json.JsonObject
            fun field(name: String) = (fixture[name] as kotlinx.serialization.json.JsonPrimitive).content
            val fresh = AccountCrypto.newDeviceKey()
            val first = HomeVault.open(field("sealed"), field("code"), null, "new", fresh)
            val phone = AccountCrypto.keyOf("03".repeat(32), first.content.members.getValue("phone"))
            val local = HomeVault.open(field("sealed"), null, null, "phone", phone)
            assertEquals(field("proof"), local.access.proof)
            assertEquals(first.access, local.access)
            assertEquals("test-copy", local.content.homes.single().key)
            if (file == "v2") System.getenv("HOUSE_VECTOR")?.let {
                java.io.File(it).writeText("""{"code":"${field("code")}","sealed":"${first.seal()}","proof":"${first.access.proof}"}""")
            }
            val raw = String(java.util.Base64.getDecoder().decode(field("sealed")))
            val obj = json.parseToJsonElement(raw) as kotlinx.serialization.json.JsonObject
            val bad = kotlinx.serialization.json.JsonObject(obj + ("publicKey" to kotlinx.serialization.json.JsonPrimitive(fresh.public)))
            val tampered = java.util.Base64.getEncoder().encodeToString(bad.toString().toByteArray())
            assertTrue(runCatching { HomeVault.open(tampered, null, null, "phone", phone) }.isFailure)
            assertTrue(runCatching { HomeVault.open(field("sealed"), null, null, "phone", fresh) }.isFailure)
            val next = local.update(local.content.homes, emptyMap(), true)
            val sealed = next.seal()
            assertEquals(true, runCatching { HomeVault.open(sealed, null, first.access, "phone", phone) }.isFailure)
            assertEquals(next.access, HomeVault.open(sealed, field("code"), null, "new", fresh).access)
            assertNotEquals(first.access.proof, next.access.proof)
        }
    }
}
