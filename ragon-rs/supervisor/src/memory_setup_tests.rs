//! The order of the changes, the record and the check after the restart (`memory_setup.rs`), on a
//! stand-in computer that keeps its settings. What is decided from which readings is in
//! `tests/memory_setup.rs`, on the built program.

use super::*;

struct Pc {
    readings: Readings,
    record: Option<String>,
    answer: Option<&'static str>,
    fails: &'static str,
    done: Vec<String>,
    said: String,
}

impl Pc {
    fn factory(answer: Option<&'static str>) -> Pc {
        let readings = Readings {
            administrator: Some(true),
            graphics_chip: Some(true),
            dedicated: Some(1872),
            physical: Some(128_682),
            commit_used: Some(10_079),
            page_file_active: Some(30_720),
            page_files: Some(vec![r"?:\pagefile.sys".into()]),
            graphics: Some((2048, vec![2048, 98_304])),
            system_drive: Some("C:".into()),
            free: Some(1_500_000),
            encryption_on: Some(false),
            restart_pending: Some(false),
        };
        Pc { readings, record: None, answer, fails: "", done: Vec::new(), said: String::new() }
    }

    fn step(&mut self, name: &str) -> Result<(), String> {
        self.done.push(name.into());
        if self.fails == name { Err("it failed".into()) } else { Ok(()) }
    }

    /// What Windows shows after the restart.
    fn restarted(&mut self) {
        let files = self.readings.page_files.clone().unwrap();
        self.readings.page_file_active = files.iter().filter_map(|line| PageFile::parse(line)).map(|file| file.least).sum::<u64>().into();
        if self.done.contains(&"graphics".to_string()) {
            self.readings.dedicated = Some(98_128);
            self.readings.physical = Some(32_426);
            self.readings.graphics.as_mut().unwrap().0 = 98_304;
        }
        self.done.clear();
        self.said.clear();
    }
}

impl Computer for Pc {
    fn read(&mut self) -> Readings {
        self.readings.clone()
    }
    fn record(&mut self) -> Result<Option<String>, String> {
        Ok(self.record.clone())
    }
    fn write_record(&mut self, text: Option<&str>) -> Result<(), String> {
        self.step("record")?;
        self.record = text.map(String::from);
        Ok(())
    }
    fn set_page_files(&mut self, lines: &[String]) -> Result<(), String> {
        self.step("page file")?;
        self.readings.page_files = Some(lines.to_vec());
        Ok(())
    }
    fn set_graphics(&mut self, mib: u64) -> Result<(), String> {
        assert_eq!(mib, 98_304);
        self.step("graphics")
    }
    fn restart(&mut self) -> Result<(), String> {
        self.step("restart")
    }
    fn ask(&mut self, _: &str) -> Option<String> {
        self.answer.map(String::from)
    }
    fn say(&mut self, line: &str) {
        self.said.push_str(line);
        self.said.push('\n');
    }
    fn now(&self) -> String {
        "2026-12-26T12:00:00Z".into()
    }
}

#[test]
fn the_old_values_are_written_first_and_the_graphics_memory_comes_last() {
    let mut pc = Pc::factory(Some("yes"));
    assert_eq!(run(&Form::Ask, &mut pc), DONE, "{}", pc.said);
    // The driver's setter restarts the computer, so there is no second restart.
    assert_eq!(pc.done, ["record", "page file", "graphics"]);
    assert_eq!(pc.readings.page_files, Some(vec![r"C:\pagefile.sys 75776 75776".to_string()]));
    let record = json::parse(pc.record.as_deref().unwrap()).unwrap();
    let before = record.get("before").unwrap();
    assert_eq!(before.get("graphics_option_mib").and_then(Value::as_u64), Some(2048));
    assert_eq!(before.get("page_files").and_then(strings), Some(vec![r"?:\pagefile.sys".to_string()]));
    assert_eq!(before.get("date").and_then(Value::as_str), Some("2026-12-26T12:00:00Z"));

    pc.restarted();
    assert_eq!(check(pc.record.as_deref().unwrap(), &pc.readings), ["graphics memory and page file are as set on 2026-12-26T12:00:00Z"]);
    // A second run has nothing to ask, also when other programs hold more memory than before.
    pc.readings.commit_used = Some(20_000);
    assert_eq!(run(&Form::Ask, &mut pc), DONE);
    assert!(pc.done.is_empty() && !pc.said.contains("restart"), "{}", pc.said);
}

#[test]
fn without_a_yes_nothing_is_changed() {
    for (form, answer) in [(Form::Ask, Some("no")), (Form::Ask, Some("")), (Form::Ask, None), (Form::Plan(None), Some("yes"))] {
        let mut pc = Pc::factory(answer);
        assert_eq!(run(&form, &mut pc), NOT_YET, "{form:?} {answer:?}");
        assert!(pc.done.is_empty() && pc.record.is_none(), "{form:?} {answer:?}");
        assert!(pc.said.contains("Nothing was changed"), "{}", pc.said);
    }
}

#[test]
fn an_unattended_run_restarts_only_with_its_own_switch() {
    let mut pc = Pc::factory(None);
    assert_eq!(run(&Form::SetAndRestart, &mut pc), DONE);
    assert_eq!(pc.done, ["record", "page file", "graphics"]);
    // A restart Windows waits for is named in the question, and without a question it is not mixed in.
    let mut pc = Pc::factory(None);
    pc.readings.restart_pending = Some(true);
    assert_eq!(run(&Form::SetAndRestart, &mut pc), REFUSED);
    assert!(pc.done.is_empty() && pc.said.contains("restart of its own"), "{}", pc.said);
    let words = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
    assert_eq!(parse(&words("--set-and-restart")), Ok(Form::SetAndRestart));
    for wrong in ["--yes", "--set-and-restart --plan", "--plan --readings", "--readings x"] {
        assert!(parse(&words(wrong)).is_err(), "{wrong}");
    }
}

#[test]
fn a_page_file_alone_is_set_with_one_restart() {
    let mut pc = Pc::factory(Some("yes"));
    pc.readings.dedicated = Some(98_128);
    pc.readings.physical = Some(32_426);
    pc.readings.graphics = None;
    assert_eq!(run(&Form::Ask, &mut pc), DONE, "{}", pc.said);
    assert_eq!(pc.done, ["record", "page file", "restart"]);
}

#[test]
fn a_step_that_fails_puts_the_page_file_back() {
    for (fails, done) in [
        ("record", &["record", "record"][..]),
        ("graphics", &["record", "page file", "graphics", "page file", "record"][..]),
    ] {
        let mut pc = Pc::factory(Some("yes"));
        pc.fails = fails;
        assert_ne!(run(&Form::Ask, &mut pc), DONE);
        assert_eq!(pc.done, done);
        assert_eq!(pc.readings.page_files, Some(vec![r"?:\pagefile.sys".to_string()]));
        assert_eq!(pc.record, None);
        assert!(!pc.done.contains(&"restart".to_string()));
    }
    let mut pc = Pc::factory(Some("yes"));
    pc.fails = "page file";
    assert_eq!(run(&Form::Ask, &mut pc), FAILED);
    assert!(pc.said.contains(r"It was: ?:\pagefile.sys"), "{}", pc.said);
}

#[test]
fn the_values_from_before_the_first_change_stay_in_the_record() {
    let mut pc = Pc::factory(Some("yes"));
    run(&Form::Ask, &mut pc);
    pc.restarted();
    // Somebody made the page file smaller since.
    pc.readings.page_files = Some(vec![r"C:\pagefile.sys 4096 4096".into()]);
    pc.readings.page_file_active = Some(4096);
    let said = check(pc.record.as_deref().unwrap(), &pc.readings);
    assert_eq!(said.len(), 1);
    assert!(said[0].contains("the page file is 4096 MB and not the 75776 MB"), "{said:?}");
    assert_eq!(run(&Form::Ask, &mut pc), DONE, "{}", pc.said);
    let record = json::parse(pc.record.as_deref().unwrap()).unwrap();
    assert_eq!(record.get("before").unwrap().get("page_files").and_then(strings), Some(vec![r"?:\pagefile.sys".to_string()]));

    pc.record = Some("{".into());
    pc.done.clear();
    assert_eq!(run(&Form::SetAndRestart, &mut pc), REFUSED);
    assert!(pc.done.is_empty());
}

#[test]
fn the_check_after_the_restart_names_each_value_that_does_not_hold() {
    let mut pc = Pc::factory(Some("yes"));
    run(&Form::Ask, &mut pc);
    let record = pc.record.clone().unwrap();
    let said = check(&record, &pc.readings);
    assert!(said.len() == 2 && said[0].contains("the graphics memory is 1.9 GB and not the 96 GB"), "{said:?}");
    let said = check(&record, &Readings::default());
    assert!(said.len() == 2 && said.iter().all(|line| line.contains("could not be read")), "{said:?}");
    assert!(check("{}", &pc.readings)[0].contains("cannot be read"));
}

/// The answer of a real PC with this chip, and answers that are none.
#[test]
fn the_graphics_programs_answer_is_read_whole_or_not_at_all() {
    let sizes = [512, 1024, 2048, 4096, 8192, 16_384, 32_768, 65_536, 98_304];
    let said = sizes.iter().fold("present_mib 2048\r\n".to_string(), |said, size| said + &format!("option_mib {size}\r\n"));
    assert_eq!(graphics_options(&said), Some((2048, sizes.to_vec())));
    for wrong in ["", "present_mib 2048", "option_mib 2048", "present_mib 2048\noption_mib many", "present_mib 1\npresent_mib 2\noption_mib 1", "no driver"] {
        assert_eq!(graphics_options(wrong), None, "{wrong}");
    }
}

#[test]
fn a_driver_that_does_not_set_it_leaves_the_way_by_hand() {
    let mut pc = Pc::factory(Some("yes"));
    pc.fails = "graphics";
    assert_eq!(run(&Form::Ask, &mut pc), FAILED);
    assert!(pc.said.contains("Variable Graphics Memory") && pc.said.contains("as it was"), "{}", pc.said);
}

/// The sizes the engine itself named, on the same memory.
#[test]
fn the_page_file_is_the_one_the_engine_names() {
    let rule = Rule::read().unwrap();
    let all = json::parse(RULE).unwrap();
    let planned = all.get("planned_mib").and_then(Value::as_array).unwrap();
    let cases = all.get("page_file_sizes").and_then(Value::as_array).unwrap();
    assert!(cases.len() >= 12);
    for case in cases {
        let number = |key: &str| case.get(key).and_then(Value::as_f64).unwrap() as i64;
        let half = planned[number("stage") as usize].as_u64().unwrap();
        assert_eq!(rule.page_file(half, number("left_without_page_file_mib")) as i64, number("page_file_mib"), "{case:?}");
    }
}
