// Build with scripts/test-home-vectors.sh. Only the iOS persistence shim is
// replaced. All crypto and the Codable models come from the shipping code.
import CryptoKit
import Foundation
import HermesKit

enum OfferVault {
    static func load<T>(_ type: T.Type, _ key: String) -> T? { fatalError() }
    static func store<T>(_ value: T, _ key: String) { fatalError() }
}

@main
struct Check {
    static func main() throws {
        let code = "0123456789ABCDEFGHJKMNPQ"
        let device = try P256.KeyAgreement.PrivateKey(rawRepresentation: Data(repeating: 3, count: 32))
        let file = URL(fileURLWithPath: "contracts/homes/v2.json")
        if CommandLine.arguments.contains("--generate") {
            let home = KeptHomes.Home(bridgeURL: URL(string: "https://house.example:8443")!, key: "test-copy")
            var vault = try HomeVault.create(code: code, homes: [home], members: ["phone": AccountCrypto.publicKey(of: device)])
            vault.access = HomeVault.access(Data(0..<32))
            let fixture = try ["code": code, "sealed": vault.seal(), "proof": vault.access.proof]
            try JSONSerialization.data(withJSONObject: fixture, options: [.sortedKeys, .prettyPrinted]).write(to: file)
        }
        // a vault made with the code carries its mark: the code adopts it (B6, 17/12)
        let made = try HomeVault.create(code: code, homes: [], members: [:])
        precondition((try? HomeVault.open(made.seal(), code: code, saved: nil, id: "x", mine: .init())) != nil, "no mark")
        for name in ["v2", "kotlin", "rust"] {
            let file = URL(fileURLWithPath: "contracts/homes/\(name).json")
            let fixture = try JSONDecoder().decode([String: String].self, from: Data(contentsOf: file))
            let a = try HomeVault.open(fixture["sealed"]!, code: code, saved: nil, id: "new", mine: .init())
            let b = try HomeVault.open(fixture["sealed"]!, code: nil, saved: nil, id: "phone", mine: device)
            precondition(a.access == b.access && a.access.proof == fixture["proof"] && a.content.homes.first?.key == "test-copy")
            var altered = try JSONSerialization.jsonObject(with: Data(base64Encoded: fixture["sealed"]!)!) as! [String: Any]
            altered["publicKey"] = AccountCrypto.publicKey(of: .init())
            let bad = try JSONSerialization.data(withJSONObject: altered).base64EncodedString()
            precondition((try? HomeVault.open(bad, code: nil, saved: nil, id: "phone", mine: device)) == nil)
            precondition((try? HomeVault.open(fixture["sealed"]!, code: nil, saved: nil, id: "phone", mine: .init())) == nil)
            var rotated = b
            rotated.access = HomeVault.access(HomeVault.random())
            rotated.content.members.removeAll()
            let next = try rotated.seal()
            precondition((try? HomeVault.open(next, code: nil, saved: a.access, id: "phone", mine: device)) == nil)
            let recovered = try HomeVault.open(next, code: code, saved: nil, id: "new", mine: .init())
            precondition(recovered.access == rotated.access && recovered.access != a.access)
            // B6 (17/12): two rotations by members, opened by the box with the first key held: linked, adopted
            let twice = try b.rotated().rotated().seal()
            let linked = try HomeVault.open(twice, code: nil, saved: a.access, id: "phone", mine: device)
            precondition(linked.content.chain?.count == 2)
            // a vault made around the recovery halves, its key the forger's: neither the box nor the code adopts it
            let forged = HomeVault(access: HomeVault.access(HomeVault.random()), content: .init(
                homes: [], members: ["phone": AccountCrypto.publicKey(of: device)], publicKey: a.content.publicKey, secret: a.content.secret))
            for (c, s) in [(code as String?, nil as KeptHomes.Access?), (nil, a.access), (code, a.access)] {
                do { _ = try HomeVault.open(try forged.seal(), code: c, saved: s, id: "phone", mine: device); preconditionFailure("forged adopted") }
                catch is HomeVault.Unproven {}
            }
            // a link altered: refused
            var relinked = b.rotated()
            relinked.content.links = relinked.content.links?.map { String($0.reversed()) }
            do { _ = try HomeVault.open(try relinked.seal(), code: nil, saved: a.access, id: "phone", mine: device); preconditionFailure("altered link") }
            catch is HomeVault.Unproven {}
            print("Swift verified \(name) recovery, membership, tamper rejection, renewal, links and marks")
        }
    }
}
