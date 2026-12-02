#!/bin/sh
# Paint every test photo; write outputs + a contact sheet. Usage: tools/run_set.sh OUTDIR [extra args]
set -e
OUT=$1; shift
mkdir -p "$OUT"
for f in ~/brushwork/testset/photos/*.jpg; do
  n=$(basename "$f" .jpg)
  SUBJ=""
  M=~/brushwork/testset/subject/$n.mask.png
  [ -f "$M" ] && [ -z "$NOSUBJ" ] && SUBJ="--mask $M --faces ${M%.mask.png}.faces.txt"
  ~/brushwork/target/release/brushwork "$f" -o "$OUT/$n.jpg" $SUBJ "$@" 2>&1 | sed "s/^/$n: /"
done
python3 ~/brushwork/tools/sheet.py "$OUT"
