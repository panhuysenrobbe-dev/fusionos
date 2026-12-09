subprocess.run(["apt-get", "update", "-qq"], check=True)
subprocess.run(["apt-get", "install", "-y", "make", "build-essential", "python3",
                "gcc-riscv64-unknown-elf", "binutils-riscv64-unknown-elf"], check=True)
if not (shutil.which("verilator") and subprocess.run(["verilator", "--version"],
        capture_output=True, text=True).stdout.startswith("Verilator 5.")):
    with urllib.request.urlopen("https://api.github.com/repos/YosysHQ/oss-cad-suite-build/releases/latest") as r:
        assets = json.load(r)["assets"]
    url = next(a["browser_download_url"] for a in assets if a["name"].startswith("oss-cad-suite-linux-x64-"))
    subprocess.run(["curl", "-fL", "--retry", "3", url, "-o", "/content/oss-cad-suite.tgz"], check=True)
    subprocess.run(["tar", "-xzf", "/content/oss-cad-suite.tgz", "-C", "/content"], check=True)
    os.environ["PATH"] = "/content/oss-cad-suite/bin:" + os.environ["PATH"]
print(subprocess.check_output(["verilator", "--version"], text=True))