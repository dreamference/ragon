//! Access lists of Windows as text (SDDL): `O:<owner>G:<group>D:<flags>(<type>;<flags>;<rights>;;;<who>)...`

use std::io;

/// Administrators, the system and the installer of Windows.
const ADMINISTRATORS: [&str; 3] = [
    "BA",
    "SY",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];
/// The right to delete the entry, take it over, or remove what is in the folder.
const REPLACE: u32 = 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x40 | 0x1000_0000;
/// As well: new files and folders, content and attributes.
const WRITE: u32 = REPLACE | 0x2 | 0x4 | 0x10 | 0x100 | 0x4000_0000;

/// The owner is an administrator, and no other account may write here. For a folder above, only what
/// could replace the folder below it counts: everybody may add to `C:\ProgramData`.
pub(crate) fn administrators_alone_write(access: &str, above: bool) -> bool {
    let trusted = |who: &str| ADMINISTRATORS.contains(&who);
    let forbidden = if above { REPLACE } else { WRITE };
    let owner = access
        .strip_prefix("O:")
        .and_then(|rest| rest.split("G:").next());
    let entries = entries(access);
    owner.is_some_and(trusted)
        && !entries.is_empty()
        && entries.iter().all(|entry| {
            let fields: Vec<&str> = entry.split(';').collect();
            let [kind, flags, given, _, _, who, ..] = fields[..] else {
                return false;
            };
            let allows = !kind.contains('D') && !pairs(flags).any(|flag| flag == "IO");
            !allows || trusted(who) || rights(given).is_some_and(|given| given & forbidden == 0)
        })
}

/// The entries of the access list, without their brackets.
fn entries(access: &str) -> Vec<&str> {
    let list = access.find("D:").map_or("", |start| &access[start..]);
    list.split('(')
        .skip(1)
        .filter_map(|entry| entry.split(')').next())
        .collect()
}

fn pairs(text: &str) -> impl Iterator<Item = &str> {
    (0..text.len())
        .step_by(2)
        .filter_map(|at| text.get(at..at + 2))
}

/// The access mask, or `None` for a name this does not know.
fn rights(text: &str) -> Option<u32> {
    if let Some(number) = text.strip_prefix("0x") {
        return u32::from_str_radix(number, 16).ok();
    }
    pairs(text).try_fold(0, |all, name| {
        let bits = match name {
            "CC" => 0x1,
            "DC" => 0x2,
            "LC" => 0x4,
            "SW" => 0x8,
            "RP" => 0x10,
            "WP" => 0x20,
            "DT" => 0x40,
            "LO" => 0x80,
            "CR" => 0x100,
            "SD" => 0x1_0000,
            "RC" => 0x2_0000,
            "WD" => 0x4_0000,
            "WO" => 0x8_0000,
            "GA" => 0x1000_0000,
            "GX" => 0x2000_0000,
            "GW" => 0x4000_0000,
            "GR" => 0x8000_0000,
            "FA" => 0x1f_01ff,
            "FR" => 0x12_0089,
            "FW" => 0x12_0116,
            "FX" => 0x12_00a0,
            _ => return None,
        };
        Some(all | bits)
    })
}

/// The access list alone, for everybody without the rights in `mask`; `None` if it is so already. The
/// rule comes first, so it goes before every rule that allows something.
pub(crate) fn denied(access: &str, mask: u32) -> io::Result<Option<String>> {
    let (flags, rest) = list(access)?;
    Ok((!is_denied(access, mask)).then(|| format!("{}(D;;{mask:#x};;;WD){rest}", kept(flags))))
}

/// The access list without the rule of [`denied`]; `None` if it has none.
pub(crate) fn allowed_again(access: &str, mask: u32) -> io::Result<Option<String>> {
    let (flags, rest) = list(access)?;
    let after = rest.split_once(')').map_or("", |(_, after)| after);
    Ok(is_denied(access, mask).then(|| format!("{}{after}", kept(flags))))
}

pub(crate) fn is_denied(access: &str, mask: u32) -> bool {
    entries(access).first().is_some_and(|entry| {
        let fields: Vec<&str> = entry.split(';').collect();
        matches!(fields[..], ["D", "", given, "", "", "WD"] if rights(given) == Some(mask))
    })
}

/// `D:<flags>` and the entries.
fn list(access: &str) -> io::Result<(&str, &str)> {
    let list = access.find("D:").map_or("", |start| &access[start..]);
    let entries = list
        .find('(')
        .ok_or_else(|| io::Error::other("it has no access list"))?;
    Ok(list.split_at(entries))
}

/// Windows drops the mark of an inherited list (AI) unless it is asked to keep it (AR).
fn kept(flags: &str) -> String {
    if flags.contains("AI") && !flags.contains("AR") {
        flags.replace("AI", "ARAI")
    } else {
        flags.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Windows 11 sets them up.
    const PROGRAM_DATA: &str = "O:SYG:SYD:PAI(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;CI;DCLCRPCR;;;BU)(A;OICI;0x1200a9;;;BU)";
    const OURS: &str = "O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

    #[test]
    fn only_a_folder_closed_to_users_is_trusted() {
        assert!(administrators_alone_write(OURS, false));
        // What a user makes below C:\ProgramData belongs to the user.
        for access in [
            &OURS.replace("O:BA", "O:S-1-5-21-1-2-3-1001"),
            &OURS.replace("0x1200a9", "0x1301bf"),
            &OURS.replace("0x1200a9", "FA"),
            &OURS.replace("0x1200a9", "XX"),
            PROGRAM_DATA,
            "O:BAG:BAD:NO_ACCESS_CONTROL",
            "",
        ] {
            assert!(!administrators_alone_write(access, false), "{access}");
        }
    }

    #[test]
    fn a_rule_is_put_first_and_exactly_that_one_is_taken_away() {
        let file = "O:BAG:BAD:AI(A;ID;FA;;;SY)(A;ID;0x1200a9;;;BU)";
        let closed = denied(file, 0x1_0156).unwrap().unwrap();
        assert_eq!(
            closed,
            "D:ARAI(D;;0x10156;;;WD)(A;ID;FA;;;SY)(A;ID;0x1200a9;;;BU)"
        );
        // As Windows prints it.
        let shown = "O:BAG:BAD:AI(D;;DCLCRPDTCRSD;;;WD)(A;ID;FA;;;SY)(A;ID;0x1200a9;;;BU)";
        assert!(is_denied(shown, 0x1_0156) && denied(shown, 0x1_0156).unwrap().is_none());
        assert_eq!(
            allowed_again(shown, 0x1_0156).unwrap().unwrap(),
            "D:ARAI(A;ID;FA;;;SY)(A;ID;0x1200a9;;;BU)"
        );
        // Another rule for everybody is somebody else's.
        let other = "O:BAG:BAD:P(D;;SD;;;WD)(A;;FA;;;BA)";
        assert!(!is_denied(other, 0x1_0156) && allowed_again(other, 0x1_0156).unwrap().is_none());
        assert!(denied("O:BAG:BAD:NO_ACCESS_CONTROL", 0x40).is_err());
    }

    #[test]
    fn a_folder_above_may_take_new_entries_but_not_lose_ours() {
        assert!(administrators_alone_write(PROGRAM_DATA, true));
        let loses = PROGRAM_DATA.replace("DCLCRPCR", "DCLCRPCRDT");
        assert!(!administrators_alone_write(&loses, true));
    }
}
