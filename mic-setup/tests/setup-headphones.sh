#!/bin/sh
# As setup.sh, for the headphone effect: install and remove on made-up playback devices in a
# throw-away Wine registry. Never run it on a real PC.
# Needs mic-setup built with the feature `trial` and AV_PLUGIN, and the DLL beside it.
# Usage: tests/setup-headphones.sh <release folder> <wine command...>
set -u
D=$1; shift
W="$*"
S="$W $D/mic-setup.exe headphones"
M="$W $D/mic-setup.exe"
DLL="$D/atomic_voice_apo.dll"
A='HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio'
K="$A\\Render"
FX='{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}'
MODES='{d3993a3f-99c2-4402-b5ec-a92a0367664b},7'
RAW='{8943b373-388c-4395-b557-bc6dbaffafdb},2'
BUS='{a45c254e-df1c-4efd-8020-67d146a850e0},24'
ME='7B1F0C5E-2D64-4E8B-A7C9-16E3D05B4F38'
MIC='C2C6A4F1-6E0B-4D0C-9A53-7D1E5B8F2A94'
OTHER='{A07032BF-3499-4A07-BDFA-FE0523773D7F}'
ROOM='3D9A64B2-81F7-4C35-9E0D-52B8C61F7A49'
DOLBY='{0EBD8505-17BB-4AE7-AD76-E86F99A425E9}'
SOUND='HKLM\SOFTWARE\Atomic Voice\Headphone Sound'
fails=0
reg() { $W reg "$@" >/dev/null 2>&1; }
show() { $W reg query "$K\\$1" /s 2>/dev/null | tr -d '\r'; }
says() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
device() { reg add "$K\\$1" /v DeviceState /t REG_DWORD /d 1 /f; reg add "$K\\$1\\FxProperties" /f; reg add "$K\\$1\\Properties" /v "$RAW" /t REG_BINARY /d 0b00000001000000ffff0000 /f; }
BARE='{00000000-0000-0000-0000-0000000000a1}'
LIST='{00000000-0000-0000-0000-0000000000b1}'
CABLE='{00000000-0000-0000-0000-0000000000c1}'
MICROPHONE='{00000000-0000-0000-0000-0000000000d1}'
device "$BARE"; device "$LIST"; device "$CABLE"
reg add "$K\\$LIST\\FxProperties" /v "$FX,15" /t REG_MULTI_SZ /d "$OTHER" /f
reg add "$K\\$LIST\\FxProperties" /v "$FX,13" /t REG_MULTI_SZ /d "$DOLBY" /f
reg add "$K\\$CABLE\\Properties" /v "$BUS" /t REG_SZ /d ROOT /f
reg add "$A\\Capture\\$MICROPHONE\\FxProperties" /f
reg add "$A\\Capture\\$MICROPHONE\\Properties" /f

# Every Windows has this one; a fresh Wine may not.
reg add 'HKLM\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects' /f
for d in "$BARE" "$LIST"; do
  before=$(show "$d")
  $S install "$d" "$DLL" --registry-only >/dev/null
  during=$(show "$d")
  says "$d: attached" 'printf "%s\n" "$during" | grep -qi "$ME"'
  says "$d: raw streams are left as they are" 'printf "%s\n" "$during" | grep -qi "0100000[0-9]*FFFF"'
  says "$d: registered" '$W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}\\InprocServer32" 2>/dev/null | grep -q "Headphones.atomic_voice_apo.dll"'
  says "$d: settings are there" '$W reg query "$SOUND" 2>/dev/null | grep -q REG_BINARY'
  says "$d: intact" '$S intact >/dev/null'
  $S remove --registry-only >/dev/null
  says "$d: removed without a trace" 'test $? -eq 0 && test "$(show "$d")" = "$before"'
  says "$d: registration and settings gone" '! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Atomic Voice" >/dev/null 2>&1'
done

$S install "$BARE" "$DLL" --registry-only >/dev/null
says "bare device: the old place, and nothing newer" 'show "$BARE" | grep -qi "$FX,2 .*$ME" && ! show "$BARE" | grep -qi "$FX,7\|$MODES"'
$S remove --registry-only >/dev/null
$S install "$LIST" "$DLL" --registry-only >/dev/null
says "maker's effects stay, first in the list" 'show "$LIST" | grep -qi "$OTHER.*$ME"'
says "3D stands ahead of the maker's effects on each app's sound" 'show "$LIST" | grep -F "$FX,13 " | grep -qi "$ROOM.*$DOLBY"'
says "3D registered, and not as one that keeps the channels" '$W reg query "HKLM\\SOFTWARE\\Classes\\AudioEngine\\AudioProcessingObjects\\{$ROOM}" 2>/dev/null | grep "Flags" | grep -qi "0xc"'
reg add "$K\\$LIST\\FxProperties" /v "$FX,13" /t REG_MULTI_SZ /d "$DOLBY" /f
says "3D wiped from the list by a driver: not intact" '! $S intact >/dev/null'
$S remove --registry-only >/dev/null
says "3D went with it" '! show "$LIST" | grep -qi "$ROOM" && show "$LIST" | grep -qi "$DOLBY" && ! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ROOM}" >/dev/null 2>&1'
$S install "$CABLE" "$DLL" --registry-only >/dev/null
says "a virtual cable is refused" 'test $? -ne 0 && ! show "$CABLE" | grep -qi "$ME"'

# Both plugins at once: each goes without harming the other.
$S install "$BARE" "$DLL" --registry-only >/dev/null
$M install "$MICROPHONE" "$DLL" --registry-only >/dev/null
says "both installed: both intact" '$S intact >/dev/null && $M intact >/dev/null'
$M remove --registry-only >/dev/null
says "microphone plugin removed: headphones still intact" '$S intact >/dev/null && $W reg query "$SOUND" >/dev/null 2>&1'
$M install "$MICROPHONE" "$DLL" --registry-only >/dev/null
$S remove --registry-only >/dev/null
says "headphone effect removed: microphone still intact" '$M intact >/dev/null && ! $W reg query "$SOUND" >/dev/null 2>&1'
$M remove --registry-only >/dev/null
says "both removed: nothing left" '! $W reg query "HKLM\\SOFTWARE\\Atomic Voice" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$MIC}" >/dev/null 2>&1'
$S install "$BARE" "$DLL" --registry-only >/dev/null
$M install "$MICROPHONE" "$DLL" --registry-only >/dev/null
$M everything remove --registry-only >/dev/null
says "both removed at once: nothing left" 'test $? -eq 0 && ! $W reg query "HKLM\\SOFTWARE\\Atomic Voice" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$MIC}" >/dev/null 2>&1 && ! $W reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{$ME}" >/dev/null 2>&1'
[ $fails -eq 0 ] && echo "all passed"
exit $fails
