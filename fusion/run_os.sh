apt-get update && apt-get install -y make verilator gcc-riscv64-unknown-elf binutils-riscv64-unknown-elf
export PATH=$HOME/.cargo/bin:$PATH
cd /content/FusionOS-main
rustup show
rustup target list --installed
make rv64-sim FUSION=/content/fusion
cat /content/fusion/build/os/console.log