# Checker corpus

Real NL2 scripts used as a false-positive regression corpus. The test
`corpus_has_no_false_positives` indexes every `.nlvm` here and asserts that the
semantic checker reports no language/type errors (performance hints are
ignored).

## Sources

### Reds-Speakers

- Repository: <https://github.com/redthirten/Reds-Speakers>
- License: MIT (see `reds-speakers/LICENSE`)
- Files: `RedsSpeaker.nlvm`, `RedsSpeakerHoriz.nlvm`
- `util/SceneObjectTools.nlvm` is a **clean-room stub** written for this
  corpus. The upstream helper is GPLv3 and is deliberately not copied into this
  MIT repository; only its public signatures are reproduced so the scripts can
  be resolved.

## Inspected but excluded

- `RobbinBob/NLVMCore` is MIT, but its `scripts/` are written for a different
  C#-like VM (`Mathf`, `List<T>`, `IEnumerator`, exceptions), not NLVM.
- `redthirten/Reds-BM-Track-Ladders`, `Reds-Panels-and-Operators`,
  `Reds-Light-Switches`, `Flying-Camera-Route-Tool` are GPLv3/NOASSERTION.
- `emonadeo/Nolimits2Sounds`, `LukeBuss/Scripted_Block_Systems_nl2`,
  `miwwow/NL2-Custom-Tracks` have no license file.

Nothing from excluded repositories is copied here.
