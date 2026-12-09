cd /home/claude/fusion; O=build/dx2
for c in f3:npx x1:npxx1; do n=${c%%:*}; s=${c#*:}
  build/vl/$s/sim +hex=build/coremark_rv64imac_i80.hex +max=200000000 > $O/cmp_${n}_cm.log 2>&1
  build/vl/$s/sim +hex=build/vecbench.hex +max=50000000 > $O/cmp_${n}_vb.log 2>&1
done
for c in f3:npx x1:npxx1; do n=${c%%:*}; s=${c#*:}
  stdbuf -oL build/vl/$s/sim +hex=build/linux/boot.hex +max=2000000000 > $O/cmp_${n}_linux.log 2>&1
done
echo CMP DONE > $O/cmp_done.txt
