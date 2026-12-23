"""Linux only. Run with python3 egress/bench.py target/release/bip-egress from bridge-rs/.
The client, site and both unmodified proxies run in a private, loopback-only network namespace.
The local hosts file is mounted in that namespace alone. RSS is sampled with 96 tunnels held.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

SITE = "93.184.216.34"
HERE = Path(__file__).resolve().parent
HEAD = b"CONNECT site.example:443 HTTP/1.1\r\nHost: site.example\r\n\r\n"


async def echo(reader, writer):
    try:
        while data := await reader.read(16384):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    finally:
        writer.close()


def cpu(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().split()
    return (int(fields[13]) + int(fields[14])) / os.sysconf("SC_CLK_TCK")


async def connect(port, host="site.example", status=200):
    started = time.perf_counter_ns()
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(HEAD.replace(b"site.example", host.encode()))
    answer = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 10)
    elapsed = (time.perf_counter_ns() - started) / 1000
    assert answer.startswith(f"HTTP/1.1 {status} ".encode()), answer
    return reader, writer, elapsed


async def saturation():
    # Keep incomplete heads open from three sources, then check both real caps without sending a head.
    held = []
    try:
        for index in range(1, 4):
            addr = (f"127.0.0.{index}", 0)
            for _ in range(128):
                held.append(await asyncio.open_connection("127.0.0.1", 3128, local_addr=addr))
            reader, writer = await asyncio.open_connection("127.0.0.1", 3128, local_addr=addr)
            assert (await asyncio.wait_for(reader.readline(), 5)).startswith(b"HTTP/1.1 429 ")
            writer.close()
        reader, writer = await asyncio.open_connection("127.0.0.1", 3128, local_addr=("127.0.0.4", 0))
        assert (await asyncio.wait_for(reader.readline(), 5)).startswith(b"HTTP/1.1 429 ")
        writer.close()
    finally:
        for _, writer in held:
            writer.close()


async def run(command, folder, count, hosts):
    policy = folder / "sites.json"
    policy.write_text(json.dumps({"agents": {"vie": {}}, "sandboxes": {"127.0.0.1": "vie"}}))
    env = dict(PATH=os.environ["PATH"], BIP_POLICY=str(policy), BIP_SANDBOXES="127.0.0.1", BIP_PORT="3128")
    proc = await asyncio.create_subprocess_exec(*command, env=env, stdout=subprocess.DEVNULL)
    try:
        for _ in range(500):
            if proc.returncode is not None:
                raise RuntimeError(f"relay exited with {proc.returncode}")
            try:
                reader, writer, _ = await connect(3128)
                break
            except ConnectionRefusedError:
                await asyncio.sleep(.01)
        else:
            raise TimeoutError("startup")
        # A change in the resolver after CONNECT cannot move this stream to a private address.
        hosts.write_text("127.0.0.1 site.example\n")
        writer.write(b"unchanged")
        assert await asyncio.wait_for(reader.readexactly(9), 5) == b"unchanged"
        writer.close()
        for host in ("site.example", "127.0.0.1", "100.91.112.69"):
            _, refused, _ = await connect(3128, host, 403)
            refused.close()
        hosts.write_text(f"{SITE} site.example\n127.0.0.1 site.example\n")
        _, refused, _ = await connect(3128, "site.example", 403)
        refused.close()
        hosts.write_text(f"{SITE} site.example\n")
        held = [await connect(3128) for _ in range(96)]
        rss = next(line for line in Path(f"/proc/{proc.pid}/status").read_text().splitlines()
                   if line.startswith("VmRSS:"))
        for _, writer, _ in held:
            writer.close()
        await asyncio.sleep(.2)
        samples = []
        before = cpu(proc.pid)
        start = time.perf_counter()
        for _ in range(count):
            _, writer, elapsed = await connect(3128)
            samples.append(elapsed)
            writer.close()
            await writer.wait_closed()
        wall = time.perf_counter() - start
        used = cpu(proc.pid) - before
        await asyncio.sleep(.2)
        await saturation()
        return dict(n=count, rss_kib=int(rss.split()[1]), cpu_s=round(used, 3), cpu_us=round(1e6*used/count, 1),
                    wall_s=round(wall, 3), p50_us=round(statistics.median(samples), 1),
                    p95_us=round(sorted(samples)[int(count*.95)], 1))
    finally:
        if proc.returncode is None:
            proc.terminate()
        await asyncio.wait_for(proc.wait(), 5)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--count", type=int, default=3000)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    # New namespaces for each sample. Reusing the same client and upstream port ranges
    # across rounds left thousands of sockets in TIME_WAIT and distorted the last round.
    if "BENCH_PARENT_NS" not in os.environ:
        order = ["python", "rust"]
        for i in range(1, args.rounds + 1):
            for label in order:
                env = dict(os.environ, BENCH_PARENT_NS=str(os.stat("/proc/self/ns/net").st_ino),
                           BENCH_PARENT_MNT=str(os.stat("/proc/self/ns/mnt").st_ino), BENCH_RELAY=label, BENCH_RUN=str(i))
                subprocess.run(["unshare", "-Urnm", sys.executable, *sys.argv], env=env, check=True)
            order.reverse()
        return
    if (os.environ["BENCH_PARENT_NS"] == str(os.stat("/proc/self/ns/net").st_ino)
            or os.environ["BENCH_PARENT_MNT"] == str(os.stat("/proc/self/ns/mnt").st_ino)
            or len(Path("/proc/net/dev").read_text().splitlines()) != 3):
        raise RuntimeError("expected private network and mount namespaces")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    subprocess.run(["ip", "addr", "add", SITE + "/32", "dev", "lo"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        hosts = folder / "hosts"
        hosts.write_text(f"{SITE} site.example\n")
        subprocess.run(["mount", "--bind", str(hosts), "/etc/hosts"], check=True)
        label = os.environ["BENCH_RELAY"]
        command = ([sys.executable, "-u", str(HERE.parent / "assets/sandbox/egress_proxy.py")]
                   if label == "python" else [str(args.binary.resolve())])
        async with await asyncio.start_server(echo, SITE, 443):
            result = await run(command, folder, args.count, hosts)
            print(json.dumps(dict(relay=label, run=int(os.environ["BENCH_RUN"]), **result)), flush=True)


if __name__ == "__main__":
    asyncio.run(main())
