#!/bin/sh
# Tests install and remove of mic-setup on made-up microphones in a throw-away Wine registry.
# Needs mic-setup built with the feature `trial` and AV_PLUGIN, and the DLL beside it.
# Usage: tests/setup.sh <release folder, with examples/deny.exe> <wine command...>
set -u
D=$1; shift
W="$*"
S="$W $D/mic-setup.exe"
K='HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
FX='{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}'
MODES='{d3993a3f-99c2-4402-b5ec-a92a0367664b},7'
RAW='{8943b373-388c-4395-b557-bc6dbaffafdb},2'
OFF='{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5'
ME='C2C6A4F1-6E0B-4D0C-9A53-7D1E5B8F2A94'
OTHER='{A07032BF-3499-4A07-BDFA-FE0523773D7F}'
fails=0
reg() { $W reg "$@" >/dev/null 2>&1; }
show() { $W reg query "$K\\$1" /s 2>/dev/null | tr -d '\r'; }
says() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
mic() { reg add "$K\\$1" /v DeviceState /t REG_DWORD /d 1 /f; reg add "$K\\$1\\FxProperties" /f; reg add "$K\\$1\\Properties" /v "$RAW" /t REG_BINARY /d "$2" /f; }
A='{00000000-0000-0000-0000-00000000000a}' # nothing on it, no raw stream
B='{00000000-0000-0000-0000-00000000000b}' # maker's list of effects, raw stream
C='{00000000-0000-0000-0000-00000000000c}' # someone else in our place
E='{00000000-0000-0000-0000-00000000000e}' # enhancements off
F='{00000000-0000-0000-0000-00000000000f}' # no effect list at all
YES=0b00000001000000ffff0000
NO=0b0000000100000000000000
mic "$A" $NO; mic "$B" $YES; mic "$C" $NO; mic "$E" $NO
reg add "$K\\$B\\FxProperties" /v "$FX,15" /t REG_MULTI_SZ /d "$OTHER" /f
reg add "$K\\$B\\FxProperties" /v "$MODES" /t REG_MULTI_SZ /d '{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}' /f
reg add "$K\\$C\\FxProperties" /v "$FX,7" /t REG_SZ /d "$OTHER" /f
reg add "$K\\$E\\FxProperties" /v "$OFF" /t REG_DWORD /d 1 /f
reg add "$K\\$F" /v DeviceState /t REG_DWORD /d 1 /f

# Every Windows has this one; a fresh Wine may not.
reg add 'HKLM\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects' /f
for m in "$A" "$B"; do
  before=$(show "$m")
  $S install "$m" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
  during=$(show "$m")
  says "$m: attached" 'printf "%s\n" "$during" | grep -qi "$ME"'
  says "$m: registered" '$W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}\\InprocServer32" 2>/dev/null | grep -q atomic_voice_apo.dll'
  $S install "$m" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
  says "$m: a second install is refused" 'test $? -ne 0 && test "$(show "$m")" = "$during"'
  if [ "$m" = "$B" ]; then
    says "$m: the maker's effect stays, first in the list" 'printf "%s\n" "$during" | grep -qi "$OTHER.*$ME"'
    says "$m: offered a raw stream before" 'printf "%s\n" "$before" | grep -qi "0100000[0-9]*FFFF"'
    says "$m: no raw stream offered any more" '! printf "%s\n" "$during" | grep -qi "0100000[0-9]*FFFF"'
  fi
  $S remove --registry-only >/dev/null
  says "$m: removed without a trace" 'test "$(show "$m")" = "$before"'
  says "$m: registration gone" '! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Atomic Voice" >/dev/null 2>&1'
done

# Bare microphone: only the old-style place. One whose driver knows effects: the newer one.
$S install "$A" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
says "bare microphone: the old place, and nothing newer" 'show "$A" | grep -qi "$FX,2 .*$ME" && ! show "$A" | grep -qi "$FX,7\|$MODES"'
$S remove --registry-only >/dev/null
reg add "$K\\$A\\FxProperties" /v "$FX,0" /t REG_SZ /d '{00000000-0000-0000-0000-000000000000}' /f
$S install "$A" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
says "driver that knows effects: the newer place, with its mode" 'show "$A" | grep -qi "$FX,7 .*$ME" && show "$A" | grep -qi "$MODES" && ! show "$A" | grep -qi "$FX,2 "'
$S remove --registry-only >/dev/null
reg delete "$K\\$A\\FxProperties" /v "$FX,0" /f

for m in "$C" "$E" "$F" '{../../x}'; do
  before=$(show "$m")
  $S install "$m" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
  says "$m: refused and untouched" 'test $? -ne 0 && test "$(show "$m")" = "$before"'
done

# The driver rewrites its list while we are installed: keep the driver's, take out only ours.
$S install "$B" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
reg add "$K\\$B\\FxProperties" /v "$FX,15" /t REG_MULTI_SZ /d "$OTHER\\0{C2C6A4F1-6E0B-4D0C-9A53-7D1E5B8F2A94}\\0{11111111-1111-1111-1111-111111111111}" /f
$S remove --registry-only >/dev/null
says "driver changed its list meanwhile: only ours is taken out" 'show "$B" | grep -qi "$OTHER.*11111111" && ! show "$B" | grep -qi "$ME"'
$S remove --registry-only >/dev/null
says "removing twice is harmless" 'test $? -eq 0'

# Windows refuses the registration (seen on a real PC): nothing may be changed, and what an
# earlier version left behind must go. deny.exe sets a key's permissions in this made-up registry.
DENY="$W $D/examples/deny.exe"
N='HKLM\SOFTWARE\Atomic Voice'
clean() { ! $W reg query "$N" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}" >/dev/null 2>&1; }
before=$(show "$A")
$DENY 'SOFTWARE\Classes\CLSID' write
says "refused: check says which right" '$S check 2>&1 | grep -q "may not add a key in SOFTWARE.Classes.CLSID"'
out=$($S install "$A" "$D/atomic_voice_apo.dll" --registry-only 2>&1)
says "refused: install changes nothing" 'printf "%s" "$out" | grep -q "nothing was changed" && clean && test "$(show "$A")" = "$before"'
$DENY 'SOFTWARE\Classes\CLSID' off

# Refused while undoing: the rest is still undone, and a second try finishes.
$S install "$A" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
$DENY "SOFTWARE\\Classes\\CLSID\\{$ME}" all
out=$($S remove --registry-only 2>&1)
says "undo is refused in one place: it says so" 'printf "%s" "$out" | grep -q "FAILED: class"'
says "undo is refused in one place: the microphone is back" 'test "$(show "$A")" = "$before"'
says "undo is refused in one place: the other registration is gone" '! $W reg query "HKLM\\SOFTWARE\\Classes\\AudioEngine\\AudioProcessingObjects\\{$ME}" >/dev/null 2>&1'
$DENY "SOFTWARE\\Classes\\CLSID\\{$ME}" off
$S remove --registry-only >/dev/null
says "undo is refused in one place: a second try finishes" 'test $? -eq 0 && clean'

# A run that stopped before it reached the microphone.
reg add "$N\\Mic" /v Microphone /t REG_SZ /d "$A" /f
$S install "$A" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
says "leftovers of an unfinished run do not block the next" 'test $? -eq 0 && show "$A" | grep -qi "$ME"'
$S remove --registry-only >/dev/null
says "and all is gone afterwards" 'clean && test "$(show "$A")" = "$before"'

# What the app asks before and after: does it fit, and does all of it still stand?
says "a usable microphone fits" '$S fits "$B" >/dev/null'
says "an unknown one does not, with a reason" '$S fits "{00000000-0000-0000-0000-0000000000ff}" | grep -q "FAILED: ."'
reg add "$K\\$A\\Properties" /v "{a45c254e-df1c-4efd-8020-67d146a850e0},24" /t REG_SZ /d ROOT /f
says "a virtual cable is refused" '$S fits "$A" | grep -q "virtual device"'
reg delete "$K\\$A\\Properties" /v "{a45c254e-df1c-4efd-8020-67d146a850e0},24" /f
says "nothing installed: not intact" '! $S intact >/dev/null'
$S install "$B" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
says "installed: intact" '$S intact >/dev/null'
reg add "$K\\$B\\Properties" /v "$RAW" /t REG_BINARY /d 0B00000001000000FFFF0000 /f
says "Windows offers the raw stream again: the app is told" '$S intact | grep -q "was changed"'
$S remove --registry-only >/dev/null
$S install "$B" "$D/atomic_voice_apo.dll" --registry-only >/dev/null
reg delete "$K\\$B\\FxProperties" /v "$FX,15" /f
says "a new driver wiped the list: the app is told" '$S intact | grep -q "was changed"'
$S remove --registry-only >/dev/null

# The app came with a newer plugin than the one that is installed.
cp "$D/atomic_voice_apo.dll" "$D/older.dll" && printf x >> "$D/older.dll"
$S install "$B" "$D/older.dll" --registry-only >/dev/null
says "an older plugin is installed: the app is told" '$S intact | grep -q "older version"'
$S remove --registry-only >/dev/null
rm -f "$D/older.dll"
[ $fails -eq 0 ] && echo "all passed"
exit $fails
