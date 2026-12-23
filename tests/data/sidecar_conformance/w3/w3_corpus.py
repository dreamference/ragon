"""Builds the W3 voice reference corpus from LibriSpeech test-clean (read speech, CC BY 4.0).

Usage: python w3_corpus.py <test-clean root> <output dir>   (needs the soundfile package)
Only the manifest is committed; the audio is rebuilt from the public archive.

WAV convention (what every wav digest in the manifest covers): mono, 16000 Hz, PCM16
little-endian, the canonical 44-byte header; each decoded float sample is clipped to
[-1, 1], multiplied by 32767 and truncated toward zero. Source files are identified by
the SHA-256 of the original .flac bytes.
"""

import hashlib
import json
import struct
import sys
from pathlib import Path

CLIP_SECONDS = (10, 30)
RATE = 16000
CONVENTION = (
    "wav: mono, 16000 Hz, PCM16 little-endian, 44-byte header; float samples clipped to "
    "[-1, 1], times 32767, truncated toward zero. source flac: sha256 of the original file bytes."
)
# The audited, name-free selection. Every transcript below was read in full and none names a
# person (real or fictional), a deity or a titled person. The builder draws exactly these ids, in
# this order, never a random or filtered sample, so a new draw cannot add an unaudited reading.
UTTERANCE_IDS = (
    "8463-294828-0023",
    "4507-16021-0041",
    "4446-2275-0012",
    "237-134500-0029",
    "5105-28233-0000",
    "4446-2273-0031",
    "1221-135767-0022",
    "7729-102255-0034",
    "672-122797-0012",
    "908-31957-0021",
    "3575-170457-0042",
    "5142-33396-0010",
    "672-122797-0001",
    "3575-170457-0041",
    "7176-92135-0017",
    "672-122797-0064",
    "6829-68769-0038",
    "1221-135767-0019",
    "672-122797-0003",
    "1284-1180-0002",
    "7176-92135-0036",
    "1580-141083-0021",
    "1089-134686-0015",
    "237-126133-0023",
    "5142-33396-0008",
    "1320-122617-0030",
    "4446-2275-0041",
    "8555-284447-0007",
    "5142-33396-0007",
    "1089-134686-0006",
    "672-122797-0022",
    "3729-6852-0042",
    "8230-279154-0004",
    "7729-102255-0033",
    "5105-28241-0013",
    "8224-274384-0008",
    "672-122797-0055",
    "4507-16021-0011",
    "2830-3980-0032",
    "1188-133604-0036",
    "7127-75947-0038",
    "1089-134691-0005",
    "2961-961-0008",
    "2300-131720-0041",
    "1221-135767-0014",
    "8555-284447-0008",
    "7176-92135-0016",
    "121-127105-0004",
    "1089-134686-0008",
    "7021-79740-0011",
    "61-70970-0005",
    "5683-32866-0003",
    "1995-1837-0005",
    "672-122797-0067",
    "8555-284447-0015",
    "3570-5694-0010",
    "1580-141083-0039",
    "3575-170457-0021",
    "1188-133604-0021",
    "4970-29093-0016",
    "237-134500-0002",
    "3570-5694-0015",
    "1580-141083-0012",
    "672-122797-0007",
    "2961-961-0017",
    "7176-92135-0004",
    "1089-134686-0009",
    "3575-170457-0014",
    "1188-133604-0017",
    "3570-5695-0007",
    "5142-33396-0013",
    "4507-16021-0016",
    "3575-170457-0023",
    "1995-1836-0003",
    "1221-135767-0008",
    "8230-279154-0027",
    "1995-1826-0011",
    "1284-134647-0000",
    "2961-961-0001",
    "8463-294825-0004",
    "672-122797-0011",
    "4446-2275-0044",
    "7127-75947-0010",
    "1188-133604-0033",
    "4507-16021-0018",
    "1284-1181-0015",
    "7729-102255-0041",
    "8455-210777-0033",
    "260-123288-0003",
    "4970-29095-0008",
    "5142-33396-0025",
    "672-122797-0049",
    "260-123440-0017",
    "6829-68771-0028",
    "2830-3980-0020",
    "8463-294828-0008",
    "61-70968-0060",
    "8224-274381-0017",
    "5142-33396-0027",
    "8455-210777-0053",
)
# Sources of the timed clips, taken in order (10 s first, then 30 s), audited the same way.
CLIP_SOURCE_IDS = (
    "3729-6852-0040",
    "2094-142345-0007",
    "5142-33396-0019",
    "8230-279154-0038",
    "1089-134686-0029",
    "61-70968-0022",
    "4507-16021-0019",
    "908-157963-0020",
    "1320-122617-0031",
    "1221-135766-0003",
    "4970-29093-0001",
    "260-123286-0002",
    "8463-294828-0006",
    "3570-5696-0001",
    "4507-16021-0050",
    "260-123286-0026",
    "260-123288-0019",
)
# SHA-256 of lower-cased name tokens met while auditing; the tests reject any manifest word
# that hashes into this set (the names themselves are not committed).
NAME_TOKEN_HASHES = (
    "02b15ef87562676a8a42f33af9a0ca6aa11e491abda98cec24e4eded61ffa78d",
    "0357513deb903a056e74a7e475247fc1ffe31d8be4c1d4a31f58dd47ae484100",
    "07d046d5fac12b3f82daf5035b9aae86db5adc8275ebfbf05ec83005a4a8ba3e",
    "09e4bfb613793aa405e8a9f4f9fcfa25cae03e4e4b74d32c1c4b27b96c3ae9ae",
    "0d300d1c97a560bbf94663891ad78c29b3dea70b0b03065d459e98e6b9dd33a6",
    "0f1324de378fb2e399bc66843abb736ca47eb638b6a05bacb23a82efb5ffd62b",
    "19ea4ac2e1a53b1267fe5a61a3b6b81f760ce4223a25b495a5e2b6183da68717",
    "1d63434f30156783a67bb89ed843f74030affaad70f5f7a33e1e64e9340ed21e",
    "248db414016d1fabca68360465bc55b4ab83177d37336d2f81bb54c248bc7f8b",
    "267eed33dc459584a996e2cb0613d1d5cfa3c64ad6d97558f477ff74a2e5f71e",
    "26e3b2a5dc54dd5812fe7e6917172e2c9a70c72a0f5d2e97a5b8eb90434b7ffa",
    "287782ef42356ef3d6551590f1ef0117b71d876df0f9b3eb58d088864770c74c",
    "2d51a3b3ca1cdf790485938566c720527b2ebbe5a1f0326316ce63aafbc385d4",
    "31611159e7e6ff7843ea4627745e89225fc866621cfcfdbd40871af4413747cc",
    "35d09995129951e27055fe755647d26bd54051ed184b705a2c5613d7bed101ce",
    "3721e1a2ad55f5ac10498a98a9069121be19ea3363cf44f18f10008728c360ad",
    "381d9ef64788ee4d21d61faed2e39c72d862b92d58689a9d9c991d38c6b4b315",
    "38508a70bc8f8513d2a7660e0a62f95fceb0d95b5119f7108ae850657fb7ce37",
    "3a40307eaa91394d484894a87467617d25c6afa62237bcdaa80385d70984e5ab",
    "3b6dc2fe604d23d364a00bc0866da68b6afbf32296e74138c0c9cf08dcb9a4ae",
    "3c1278cca70abdbe38172fe8ba9770699682da124005d0dfc15379b9d6a4ba2a",
    "3c52384d8749fcb4112b25156115a48d8e646f45f29ae4625967e66c1a569bb7",
    "3f8d40ad6a1d0038b8c334303fe06e70df25a1b78220855f6acc3aec951ffb3b",
    "42db918fc5b131df622630362b1f61b9b16bef2381556399b98695bb9a2373f9",
    "444b759c5264422ea582403ae2083d2447fd226a2e40795968dd740e9202cb97",
    "46c4c923178acf98a9335791af273d4afd2d13e130e24672a753704ed854409f",
    "49a784da67014c019ff5901e3256141829b5a01543716ea782bc7be102002b2f",
    "4ece2f2d83a4930caba99ee59c3e0266da5933b6682c28f4df999bad716a1a89",
    "507c24631a633db553beb4f1e7069c22097c08a44622b687a69dae5c93a71697",
    "5463f6e63b69781c30c7ea693229e4446e1f5623bbe4e66fd7ac64d9e0e3f0cd",
    "56a4fde1517be3a1209e01549dd89a42dfce2e9870714dbc21a23143b6636abe",
    "56c856e38e9a948599a8a7827a0f84ec9a25bbef2ff601f6242d019fe3ffe441",
    "5f16795c54ab7de419edf8e9c6da6065f7dd448f122fcbc9815c67daa566ba8e",
    "619bc82e0d200e4ad4e6bd13e7b068c7da60e10b794565db20ff8caa43e38081",
    "61f3aef5104fbe6504a769e3aadb8c0b0b19bc9796ba713189197af5f78363d5",
    "67fc36385bb47db091a4d850d450021a8b7ba3b58615fc918808d4e636d8ad46",
    "6bf3d7f77d878d880a274272b6717bb4dafd5e147573060980ec2028d63ecaa3",
    "6d27641e2684684537fb3f401639558228855c1d5721fd1b4b29fd70e8cffd1e",
    "6eccae6877cf656aa30e3dca5cd966b41ea72f7108d2b76e39753222c431961f",
    "715773c66c9347749f5921bdce502d7de7081e19d07c7b40a70f19665700d919",
    "7991d51fe699b9e7da97be2edcc528fc5a364e88e6c0e5d83cc96f4e865a64c2",
    "7a3b3573cac24bf3922c7294de56c9f17013da092bfcdb33fc663de934e9546e",
    "7b38a082f6c79cb086952127dc32d4c66a6b555122bd1407488b66dd1f7c2bd2",
    "7d445240c97cb8b39b22030981d77679608f91c7a4000e41a1794cde953a1846",
    "7d6e79f610f6a52384654e92857b725f18dbd97ef074bbf7f94a4b7758d0b4c0",
    "7dbef27a673fea6454664f4fbe9685f3bc3cf1813eea89267bc99641e4d59517",
    "822c4f87a1b1de6dd20d73e78077092bbe148863f328c463996d70c003781556",
    "87e4571bc7b47363d74a65592c50a1eccb5afdc5bd3036d119f8c84c934b37da",
    "8bf140db34c3fc03ca732867002d7396b59434818c0b5cbaa65aace6c4dd3b81",
    "8e924025a26c584ad4ac6365116e09b852ae6b7016da4c0851e269348d93c228",
    "8ed3d27fe50e9b60dc78bd80ae75788ecfe22f4af26b10bbf249eef194b8879d",
    "90b8de4051f02b7a29484341f3a903e1b2c6a233f5465e19c634535c7b315e6f",
    "918f3010547e8f88645f2c996d4c71640ff1038c6bf9ac69a8a75d4bba387509",
    "927a3aed189d610b2e151c4208913b3ed0cb38f6be613756819b1513c8924d7f",
    "94dde249a92645ab83e0dcd19a790243cd926992de34c468580df09cbb8c9ba8",
    "94ee5c460799b646ffdd3f4a126c3984b839a57a46da71ece38eefe5f58ddd5a",
    "972964b66bdfe6b5b181c5112a6a0470204f64661ee7e3efb9aab0ce3cc403ff",
    "998704f7fc5cb6ca9b80947931cbc1e724680a51ff9b45e6e49b282608a10db1",
    "9f2a08fde416cef2158943241fee1dd8f3cca092afddef1d53ae82318e05f63e",
    "a0ec927b1044a5e945fbd9cf4370b4be1bc1ebc93bca51bc37f02a8814196bde",
    "a54e71f0e17f5aaf7946e66ab42cf3b1fd4e61d60581736c9f0eb1c3f794eb7c",
    "a8efae693f0958cfa9a4f366bcba2dce0afd8af6025dc05b574f694f9c1aa6cc",
    "a9b763256d2fdbe9b36ca9837bedebdbb9f1ca0e182e0972cd44e6bbbb84a14f",
    "ac4184a900a025223c785f6b1f94cbd035269a89e158021160ddcf38962c5d9f",
    "b026bccaaff344acbd5c046751242877fc311966541bc4409bac93f0a2a468fc",
    "b240c3aa1388d5bc6da9917cb3403c6f5ce04927696eb161a1535740ca078586",
    "ba10ba52c6e6fbd0df8690d5793d58b6cf4e3b0bc7b61ed300b47f3e452306d1",
    "bf45ea8c5ea97f3d48f7665557fa10410a93e826f5d7b328865889bbdd008dfb",
    "c30d8b13bcc759e8b965c2e3406e850caf074147f084c57b20e6aaa987e4f458",
    "c6d17a3613b9914e68707fcfac8410f097643bc5840681bb533030d73cbb18f8",
    "c70cf8a1f8f280d666f2a6b63b22dc9e0a543f46510bd8eb371cfe37fa96f6f4",
    "cb2e17c7f3ea42d2f7a761c62b84f7601203575363f8531ec7f81c7c9db731b6",
    "cd228270ce068e3301ecfaf0b3bcf3249c79fa09df5992ab4dc7c77932dcd6f9",
    "cfe56f828c92f2ae9ee33ef5974a88ff2c91844a9e17707b5d39c1f0a6cfeeef",
    "d0319943fea0fe9e30f469c07c80e43883f9f183034cf7d218e43f19d9d4f8a3",
    "d486342d12f1b5f5ee0c951f6697aa6b26337b481903a270a140e59ce1e92778",
    "d7b7e5a7937eee08cde7e53f0ea84e942c4ffb5e0630ba0478b2dfbfbc1c4b59",
    "daadcb16cfd1e338b5cc1ade8d889900c67513e1995e2f28d01975950164f4d8",
    "dc99e9aa86fab83a062cff5e0808391757071a3d5dbb942802d5f923aaead3b4",
    "df46219531cb5d522d0845901978dccfa286a5b0437f4f9cd4e485064f6b632c",
    "e1608f75c5d7813f3d4031cb30bfb786507d98137538ff8e128a6ff74e84e643",
    "e54d3c1bb7228300cd6b049e5a0c24f20e3a47efd3d97a4b08247e8352e68968",
    "e835e72c14c090fe5766c921ab084f9d1db3dac635d2b57cdbc8ed3494f60ded",
    "edf10d60331f6bacb92ced9aec8da18b5cd8962f40dbffbcc4f2b56cfdfeb258",
    "eee9e0172bbf5a80265c631143abb58c37f3cb91f91a099ce70246045e818328",
    "f131d724ea76232e703450f2cb7824a237463ee80379bef4447f4f3962459533",
    "f38080407c561434f5a22d5dfdc7406fb2ea9b97b29c8ffb5f75d23a36314430",
    "f556f828a9b7ebe4206e87c425c2bb04870138cddffdd0ea74de7f230230172d",
    "f6f7e983afc59354c91673d637c22072ec68f710794f899ae7472dff7b7508e4",
    "fcfe5105271357897f5f51e474fda6cd5980ea4864df159cf12787cc486a6056",
    "ffd0aee5edcfef725d6c7d4b39ccb66bd090e7cef9d67b80e0bd6c3c72637e2d",
)


def pcm16_wav(samples):
    data = b"".join(struct.pack("<h", int(max(-1.0, min(1.0, float(s))) * 32767)) for s in samples)
    header = (
        b"RIFF"
        + struct.pack("<I", 36 + len(data))
        + b"WAVEfmt "
        + struct.pack("<IHHIIHH", 16, 1, 1, RATE, RATE * 2, 2, 16)
    )
    return header + b"data" + struct.pack("<I", len(data)) + data


def _sha(data):
    return hashlib.sha256(data).hexdigest()


def read_flac(path):
    import soundfile

    samples, rate = soundfile.read(str(path))
    return samples, rate


def build(root, out, read_audio=read_flac):
    root, out = Path(root), Path(out)
    (out / "wav").mkdir(parents=True, exist_ok=True)
    refs = {}
    for trans in sorted(root.glob("*/*/*.trans.txt")):
        for line in trans.read_text().splitlines():
            uid, text = line.split(" ", 1)
            refs[uid] = (trans.parent / f"{uid}.flac", text)
    missing = [i for i in UTTERANCE_IDS + CLIP_SOURCE_IDS if i not in refs]
    if missing:
        raise SystemExit(f"not in the archive: {missing}")

    def decode(uid):
        samples, rate = read_audio(refs[uid][0])
        assert rate == RATE
        return samples

    manifest = {
        "source": "LibriSpeech test-clean (CC BY 4.0, read speech)",
        "convention": CONVENTION,
        "utterances": [],
        "clips": [],
    }
    for uid in UTTERANCE_IDS:
        samples = decode(uid)
        wav = pcm16_wav(samples)
        (out / "wav" / f"{uid}.wav").write_bytes(wav)
        manifest["utterances"].append(
            {
                "id": uid,
                "seconds": round(len(samples) / RATE, 3),
                "source_flac_sha256": _sha(refs[uid][0].read_bytes()),
                "sha256": _sha(wav),
                "text": refs[uid][1],
            }
        )
    rest, k = CLIP_SOURCE_IDS, 0
    for target in CLIP_SECONDS:
        parts, used = [], []
        while sum(len(p) for p in parts) < target * RATE:
            parts.append(list(decode(rest[k])))
            used.append(rest[k])
            k += 1
        wav = pcm16_wav([s for p in parts for s in p][: target * RATE])
        (out / "wav" / f"clip{target}.wav").write_bytes(wav)
        manifest["clips"].append(
            {
                "name": f"clip{target}",
                "seconds": target,
                "sha256": _sha(wav),
                "from": used,
                "note": "ordered concatenation of the sources, cut at the length; no reference text",
            }
        )
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    names = [f"{out}/wav/{u['id']}.wav\n" for u in manifest["utterances"]]
    (out / "utt.list").write_text("".join(names))
    for target in CLIP_SECONDS:
        (out / f"warm{target}.list").write_text(f"{out}/wav/clip{target}.wav\n" * 7)
    return manifest


if __name__ == "__main__":
    build(sys.argv[1], sys.argv[2])
