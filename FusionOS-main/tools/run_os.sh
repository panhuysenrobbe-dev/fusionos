#!/bin/bash
# Run an OS image on the Fusion phone-platform simulator and capture its console and its first frame.
#   tools/run_os.sh <image.elf | image.bin | image.hex> [options]
#     --full        whole chip (10 harts) instead of hart 0 only
#     --x1          the X1 chip instead of F3 (with --full: 4 Prime + 6 Performance)
#     --max N       stop after N clocks (default 200000000 = 0.2 s of chip time, about 80 minutes of simulation)
#     --panel       after power-off also wait for one scanned frame and save what the panel received
#     --out DIR     output directory (default build/os)
# The image must be linked at 0x8000_0000 (entry = first byte, machine mode, every hart starts there).
# Output: DIR/console.log (everything the OS printed), DIR/sim.log (simulator report), DIR/frame.png (display memory
# at power-off), DIR/panel.png (with --panel).
set -e
cd $(dirname $0)/..
IMG=$1; shift || true
[ -f "$IMG" ] || { sed -n 2,11p $0; exit 1; }
CHIP=f3; FULL=""; MAX=200000000; PANEL=""; OUT=build/os
while [ $# -gt 0 ]; do case $1 in
  --full) FULL=1 ;;  --x1) CHIP=x1 ;;  --max) MAX=$2; shift ;;  --panel) PANEL=1 ;;  --out) OUT=$2; shift ;;
  *) echo "unknown option $1"; exit 1 ;; esac; shift; done
mkdir -p $OUT
case $CHIP$FULL in f3) SIM=build/vl/m4h1/sim; B=h1 ;; f31) SIM=build/vl/m4/sim; B=full ;;
  x1) SIM=build/vl/m4x1h1/sim; B=x1h1 ;; x11) SIM=build/vl/m4x1/sim; B=x1 ;; esac
[ -x $SIM ] || bash tools/build_m4.sh $B
case "$IMG" in
  *.hex) cp "$IMG" $OUT/os.hex ;;
  *) if head -c 4 "$IMG" | grep -q $'\x7fELF'; then
       LOW=$(riscv64-unknown-elf-readelf -lW "$IMG" | awk '$1=="LOAD" && $6!="0x000000" {print $4}' | sort | head -1)
       ENTRY=$(riscv64-unknown-elf-readelf -hW "$IMG" | awk '/Entry point/ {print $4}')
       echo "ELF: lowest load address $LOW, entry $ENTRY"
       [ $((LOW)) -eq $((0x80000000)) ] || { echo "error: image must be linked at 0x80000000"; exit 1; }
       [ $((ENTRY)) -eq $((0x80000000)) ] || echo "warning: entry point is not 0x80000000; the chip starts at 0x80000000"
       riscv64-unknown-elf-objcopy -O binary "$IMG" $OUT/os.bin
     else cp "$IMG" $OUT/os.bin; fi
     SZ=$(stat -c %s $OUT/os.bin); echo "image: $SZ bytes"
     [ $SZ -le 134217728 ] || { echo "error: image larger than the 128 MB load window"; exit 1; }
     python3 tools/bin2hex.py $OUT/os.bin $OUT/os.hex ;;
esac
ARGS="+hex=$OUT/os.hex +max=$MAX +fb=$OUT/frame.hex"
[ -n "$PANEL" ] && ARGS="$ARGS +panel=$OUT/panel.hex"
echo "running $SIM $ARGS"
T0=$(date +%s)
stdbuf -oL $SIM $ARGS | tee $OUT/sim.log
echo "wall time $(( $(date +%s) - T0 )) s"
# console = everything before the simulator's power-off report
awk '/^POWEROFF code=|^RESULT TIMEOUT/ {exit} {print}' $OUT/sim.log > $OUT/console.log
grep -E "^POWEROFF|^RESULT|^PANEL|display_frames" $OUT/sim.log || true
[ -f $OUT/frame.hex ] && python3 tools/fb2png.py --argb 1080 2340 $OUT/frame.hex $OUT/frame.png
[ -f $OUT/panel.hex ] && python3 tools/fb2png.py --argb 1080 2340 $OUT/panel.hex $OUT/panel.png
exit 0
