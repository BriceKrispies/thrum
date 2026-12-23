"""Build Thrum for the browser and serve it to phones on the local network.

    python scripts/web.py            build, then serve over HTTPS
    python scripts/web.py --no-build serve what is already in out/web/site
    python scripts/web.py --export DIR  build, and put what a static host needs in DIR

WebGPU only works on a secure page, so the server makes itself a certificate (kept in
out/web/cert). Nobody has vouched for it: the browser warns once, and you go on.
Only out/web/site is served.
"""
import argparse, functools, gzip, http.server, os, shutil, socket, ssl, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "out" / "web"
SITE, CERT = OUT / "site", OUT / "cert"
CHARACTERS = ROOT / "out" / "characters"
PACK = {".wasm", ".glb", ".bin", ".js", ".json", ".html"}


def lan_address():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.connect(("192.0.2.1", 9))  # picks the outgoing interface; sends nothing
        return s.getsockname()[0]


def squeeze(folder):
    """Compress what is worth it, unless that has been done."""
    for f in folder.rglob("*"):
        z = f.with_name(f.name + ".gz")
        if f.is_file() and f.suffix in PACK and not (z.exists() and z.stat().st_mtime >= f.stat().st_mtime):
            z.write_bytes(gzip.compress(f.read_bytes(), 6))


def publish_characters():
    """Bring the served characters up to date; the pages pick them up when reloaded."""
    shutil.copytree(CHARACTERS, SITE / "characters", dirs_exist_ok=True)
    squeeze(SITE / "characters")


def build():
    # sccache cannot start web-sys's very long compiler command line on Windows.
    # Error messages in the program name source files: keep this computer's folders out of them.
    homes = {str(Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")): "cargo", str(ROOT): "thrum", str(Path.home()): "home"}
    flags = "\x1f".join(["-Ctarget-feature=+simd128", *(f"--remap-path-prefix={a}={b}" for a, b in sorted(homes.items(), key=lambda x: len(x[0])))])
    env = {**os.environ, "RUSTC_WRAPPER": "", "CARGO_BUILD_RUSTC_WRAPPER": "", "CARGO_ENCODED_RUSTFLAGS": flags}
    local = ROOT / "out" / "tools" / "bin" / "wasm-bindgen.exe"
    tool = str(local) if local.exists() else "wasm-bindgen"
    SITE.mkdir(parents=True, exist_ok=True)
    wasm = ROOT / "target" / "wasm32-unknown-unknown" / "release" / "thrum_web.wasm"
    for name, features in (("thrum_web", []), ("thrum_creatures", ["--features", "creatures"])):
        subprocess.run(["cargo", "build", "--release", "-p", "thrum-web", "--target", "wasm32-unknown-unknown", *features], cwd=ROOT, env=env, check=True)
        subprocess.run([tool, "--target", "web", "--no-typescript", "--remove-name-section", "--remove-producers-section", "--out-name", name, "--out-dir", str(SITE / "pkg"), str(wasm)], check=True)
    shutil.copytree(ROOT / "crates" / "thrum-web" / "www", SITE, dirs_exist_ok=True)
    publish_characters()
    shutil.copytree(ROOT / "crates" / "thrum-stage" / "scenes", SITE / "scenes", dirs_exist_ok=True)
    (SITE / "creatures").mkdir(exist_ok=True)
    for name in ("quill", "tansy_parts"):
        shutil.copy2(ROOT / "creatures" / f"{name}.json", SITE / "creatures" / f"{name}.json")
    squeeze(SITE)


def export(folder):
    """The site as a static host takes it: the big files only compressed, the others only as they are."""
    folder = Path(folder)
    if folder.exists() and any(folder.iterdir()):
        sys.exit(f"{folder} is not empty")
    for f in SITE.rglob("*"):
        big = f.suffix in {".bin", ".glb"}
        packed = f.suffix == ".gz" and Path(f.stem).suffix in {".bin", ".glb"}
        if f.is_file() and (packed or not big and f.suffix != ".gz"):
            to = folder / f.relative_to(SITE)
            to.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(f, to)
    (folder / ".nojekyll").touch()
    print(f"{sum(f.stat().st_size for f in folder.rglob('*') if f.is_file()) / 1e6:.0f} MB in {folder}")


def certificate(ip):
    crt, key, made_for = CERT / "site.crt", CERT / "site.key", CERT / "address"
    if not (crt.exists() and key.exists() and made_for.exists() and made_for.read_text() == ip):
        CERT.mkdir(parents=True, exist_ok=True)
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "365", "-keyout", str(key), "-out", str(crt),
                        "-subj", "/CN=Thrum local viewer", "-addext", f"subjectAltName=IP:{ip},IP:127.0.0.1,DNS:localhost"],
                       check=True, capture_output=True, env={**os.environ, "MSYS_NO_PATHCONV": "1"})
        made_for.write_text(ip)
    return crt, key


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map, ".js": "text/javascript", ".wasm": "application/wasm", ".glb": "model/gltf-binary"}
    protocol_version = "HTTP/1.1"
    timeout = 60

    def do_GET(self):
        path = Path(self.translate_path(self.path))
        if path.is_dir():
            path = path / "index.html"
        packed = path.with_name(path.name + ".gz")
        if not path.is_file():
            return self.send_error(404)
        zipped = packed.is_file() and "gzip" in self.headers.get("Accept-Encoding", "")
        body = packed if zipped else path
        self.send_response(200)
        self.send_header("Content-Type", self.guess_type(str(path)))
        self.send_header("Content-Length", str(body.stat().st_size))
        self.send_header("Cache-Control", "no-cache")
        if zipped:
            self.send_header("Content-Encoding", "gzip")
        self.end_headers()
        with open(body, "rb") as f:
            shutil.copyfileobj(f, self.wfile)


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def finish_request(self, request, address):
        # The handshake runs on the connection's own thread, so a slow phone holds up nobody.
        request.settimeout(20)
        try:
            tls = self.tls.wrap_socket(request, server_side=True)
        except OSError:
            return  # a browser that is still deciding about the certificate
        try:
            super().finish_request(tls, address)
        except OSError:
            pass
        finally:
            tls.close()


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--no-build", action="store_true")
    a.add_argument("--port", type=int, default=8443)
    a.add_argument("--export", metavar="DIR")
    a = a.parse_args()
    if not a.no_build:
        build()
    if a.export:
        return export(a.export)
    ip = lan_address()
    crt, key = certificate(ip)
    s = Server(("0.0.0.0", a.port), functools.partial(Handler, directory=str(SITE)))
    s.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    s.tls.load_cert_chain(crt, key)
    print(f"On this computer: https://localhost:{a.port}\nOn your phone:    https://{ip}:{a.port}", flush=True)
    try:
        s.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
