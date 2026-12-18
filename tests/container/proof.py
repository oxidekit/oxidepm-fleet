"""Run the isolated two-host proof and retain checksummed observations."""

import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import traceback

from scenarios import HOSTS, SCENARIOS, participants


ROOT = Path(__file__).resolve().parents[2]
DEFERRED = {"omarchy-plugin": "not run: Omarchy plugin not built"}
CORE = ("oxidepm", "oxidepmd", "oxidepm-sandbox")
FLEET = ("fleet", "fleetd")
VERSION = re.compile(r"^(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")


def version_at_least(tokens, minimum=(0, 5, 0)):
    for token in tokens:
        match = VERSION.fullmatch(token)
        if not match:
            continue
        parsed = tuple(int(part) for part in match.groups()[:3])
        if parsed > minimum or (parsed == minimum and match[4] is None):
            return True
    return False


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(args, *, env=None, data=None, timeout=45, code=0):
    result = subprocess.run(
        args, cwd=ROOT, env=env, input=data, capture_output=True, timeout=timeout,
    )
    if code is not None and result.returncode != code:
        raise RuntimeError(
            f"{shlex.join(map(str, args))}: exit {result.returncode}, expected {code}\n"
            f"{(result.stdout + result.stderr).decode(errors='replace').strip()}"
        )
    return result


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


class Proof:
    def __init__(self, evidence, runtime, binaries):
        self.evidence = evidence
        self.project = evidence.name
        self.image = f"{self.project}:proof"
        self.runtime = runtime
        self.env = os.environ | {
            "FLEET_PROOF_PROJECT": self.project,
            "FLEET_PROOF_RUNTIME": str(runtime),
            "FLEET_PROOF_BIN": str(binaries),
            "FLEET_PROOF_IMAGE": self.image,
        }
        self.scenario = None
        self.artifacts = []
        self.manifest = {}

    def compose(self, *args, **options):
        return run(("docker", "compose", "--env-file", "/dev/null", "--project-name", self.project,
                    "-f", ROOT / "compose.yml", *args), env=self.env, **options)

    def require_local_docker(self):
        endpoint = self.env.get("DOCKER_HOST")
        if self.env.get("DOCKER_CONTEXT") or not endpoint:
            endpoint = run(("docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"),
                           env=self.env).stdout.decode().strip()
        require(endpoint.startswith("unix:///"), "the proof requires a local Docker socket")

    def exec(self, host, *args, root=False, **options):
        user = "root" if root else "fleet-proof"
        return self.compose("exec", "-T", "--user", user, host, *args, **options)

    def output(self, host, *args, **options):
        return self.exec(host, *args, **options).stdout

    def json(self, host, *args):
        return json.loads(self.output(host, *args))

    def reject(self, host, diagnostic, *args, **options):
        result = self.exec(host, *args, code=None, **options)
        require(result.returncode != 0 and diagnostic in result.stderr,
                f"expected refusal {diagnostic!r}, got exit {result.returncode}\n{result.stderr!r}")
        return result.stderr

    def confirm(self, host, answer, *args):
        return self.output(host, "script", "-q", "-e", "-c", shlex.join(args), "/dev/null",
                           data=(answer + "\n").encode())

    def read(self, host, name):
        return self.output(host, "cat", name)

    def write(self, host, name, data):
        # The host run directory is bound only to the corresponding container.
        root = self.runtime / host
        path = (root / name.removeprefix("/state/")).resolve()
        require(host in HOSTS and name.startswith("/state/") and path.is_relative_to(root),
                "proof input must be in a node's private state")
        require(not path.exists(), f"proof input already exists: {name}")
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
            staged = Path(file.name)
            try:
                file.write(data)
                file.close()
                staged.replace(path)
            finally:
                staged.unlink(missing_ok=True)

    def artifact(self, name, data):
        path = self.evidence / f"{self.scenario}-{name}"
        if not isinstance(data, bytes):
            data = (json.dumps(data, indent=2, sort_keys=True) + "\n").encode()
        path.write_bytes(data)
        self.artifacts.append({"file": path.name, "sha256": digest(path)})

    def begin(self, scenario):
        self.scenario = scenario
        self.artifacts = []
        self.manifest = {}

    def finish(self, result, detail=None):
        level = "container-tested" if result == "PASS" else "none"
        record = {"scenario": self.scenario, "result": result, "proof_level": level,
                  "artifacts": self.artifacts, **self.manifest}
        if detail is not None:
            record["detail"] = detail
        (self.evidence / f"{self.scenario}.json").write_text(json.dumps(record, indent=2) + "\n")
        print(f"{result} {self.scenario} [{level}]" + (f" — {detail}" if detail else ""), flush=True)

    def fail(self, error):
        self.artifact("failure.txt", traceback.format_exc().encode())
        self.finish("FAIL", str(error) or f"{type(error).__name__} (see failure.txt)")

    def launch(self):
        for host in HOSTS:
            for name in ("h", "f", "o", "t", "transfer"):
                (self.runtime / host / name).mkdir(parents=True)
            self.write(host, "/state/f/participants.json", participants(host))
        context = self.runtime / "build"
        context.mkdir()
        command = ("docker", "build", "--target", "container-proof", "--label", "oxidepm.suite=container-proof",
                   "--label", f"oxidepm.proof={self.project}", "--build-arg", f"PROOF_UID={os.getuid()}",
                   "--tag", self.image, "--file", "-", context)
        built = run(command, data=(ROOT / "Dockerfile.test").read_bytes(), timeout=1200, code=None)
        self.artifact("image-build.log", built.stdout + built.stderr)
        require(built.returncode == 0, "proof image build failed (see image-build.log)")
        self.compose("up", "--detach", "--wait", "--wait-timeout", "45", timeout=60)
        self.check_isolation()
        for host in HOSTS:
            for binary in ("oxidepm", "oxidepmd"):
                version = self.output(host, binary, "--version").decode().split()
                require(version_at_least(version), f"expected OxidePM 0.5.0 or later, got {version}")
            status = self.json(host, "oxidepm", "status", "--json")
            require(status["schema"] == 1 and status["apps"] == [],
                    f"expected an empty, running daemon on {host}")

    def check_isolation(self):
        network = f"{self.project}-network"
        config, = json.loads(run(("docker", "network", "inspect", network), env=self.env).stdout)
        expected = {f"{self.project}-{host}" for host in HOSTS}
        require(config["Internal"] and config["Labels"]["oxidepm.suite"] == "container-proof",
                "proof network is not private and labelled")
        require({member["Name"] for member in config["Containers"].values()} == expected,
                "unexpected containers on the proof network")
        for name in sorted(expected):
            node, = json.loads(run(("docker", "container", "inspect", name), env=self.env).stdout)
            require(node["Config"]["Labels"]["oxidepm.suite"] == "container-proof"
                    and set(node["NetworkSettings"]["Networks"]) == {network}
                    and not node["HostConfig"]["PortBindings"],
                    f"incorrect network isolation for {name}")
        self.artifact("network.json", {"internal": True, "containers": sorted(expected), "published_ports": 0})

    def cleanup(self):
        self.begin("cleanup")
        try:
            logs = self.compose("logs", "--no-color", code=None)
            self.artifact("nodes.log", logs.stdout + logs.stderr)
            self.compose("down", "--timeout", "10", timeout=60)
            remaining = run(("docker", "ps", "-aq", "--filter", f"label=com.docker.compose.project={self.project}"),
                            env=self.env).stdout
            networks = run(("docker", "network", "ls", "-q", "--filter",
                            f"label=com.docker.compose.project={self.project}"), env=self.env).stdout
            require(not remaining and not networks, "proof resources were left running")
            image = run(("docker", "image", "inspect", "--format", '{{index .Config.Labels "oxidepm.proof"}}',
                         self.image), env=self.env, code=None)
            if image.returncode == 0:
                require(image.stdout.decode().strip() == self.project, "unexpected proof image owner")
                run(("docker", "image", "rm", self.image), env=self.env)
        except (RuntimeError, subprocess.TimeoutExpired) as error:
            self.fail(error)
            return False
        self.finish("PASS")
        return True


def prepare_binaries(bin_dir):
    core = Path(os.environ["OXIDEPM_CORE_TARGET_DIR"]).resolve() / "debug"
    fleet = Path(os.environ["CARGO_TARGET_DIR"]).resolve() / "debug"
    for name in CORE:
        require((core / name).is_file(), f"missing {core / name}; prepare the OxidePM 0.5.0 or later binaries")
    env = os.environ | {"CARGO_BUILD_JOBS": "8", "CARGO_INCREMENTAL": "0"}
    subprocess.run(("cargo", "build", "--offline", "--locked", "-p", "fleet", "-p", "fleetd",
                    "--bin", "fleet", "--bin", "fleetd"), cwd=ROOT, env=env, check=True)
    for source, names in ((core, CORE), (fleet, FLEET)):
        for name in names:
            subprocess.run(("strip", "-o", bin_dir / name, source / name), check=True)
    return {name: digest(bin_dir / name) for name in (*CORE, *FLEET)}


def main():
    os.umask(0o077)
    require(__debug__, "proof assertions require Python optimization to be disabled")
    require(os.getuid() != 0, "run the proof as an unprivileged host user")
    home = Path(os.environ["FLEET_PROOF_HOME"]).resolve(strict=True)
    require(home.is_dir() and home.stat().st_uid == os.getuid() and home.stat().st_mode & 0o077 == 0,
            "FLEET_PROOF_HOME must be an owner-only directory")
    evidence_root = home / "evidence"
    evidence_root.mkdir(exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="oxd-proof-", dir=evidence_root))
    print(f"Proof evidence: {evidence}", flush=True)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    target.mkdir(parents=True, exist_ok=True)
    with (tempfile.TemporaryDirectory(dir=home, prefix="runtime-") as runtime,
          tempfile.TemporaryDirectory(dir=target, prefix="proof-bin-") as binaries):
        # The two named accounts need to execute the binaries, while the operator's state stays private.
        bin_dir = Path(binaries)
        bin_dir.chmod(0o755)
        proof = Proof(evidence, Path(runtime), bin_dir)
        proof.begin("setup")
        started = False
        failed = False
        try:
            try:
                proof.require_local_docker()
                proof.artifact("binary-checksums.json", prepare_binaries(bin_dir))
                for binary in bin_dir.iterdir():
                    binary.chmod(0o755)
                started = True
                proof.launch()
                proof.finish("PASS")
            except Exception as error:
                proof.fail(error)
                failed = True
            ready = not failed
            for name, scenario in SCENARIOS.items():
                proof.begin(name)
                if not ready:
                    proof.finish("NOT RUN", "setup failed")
                    continue
                try:
                    scenario(proof)
                    proof.finish("PASS")
                except Exception as error:
                    proof.fail(error)
                    failed = True
            for name, reason in DEFERRED.items():
                proof.begin(name)
                proof.finish("NOT RUN", reason)
        finally:
            if started:
                failed = not proof.cleanup() or failed
        return int(failed)


if __name__ == "__main__":
    sys.exit(main())
