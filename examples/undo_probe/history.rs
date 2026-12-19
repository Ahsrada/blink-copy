//! Release both Shell jobs and individual file handles before manual Undo/Redo.
//! Never send keys. Only the interactive variant requests undo records.
use super::{Mode, guard_copy, identity, pin, run_many, verify};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

struct Sample {
    name: String,
    data: String,
    note: String,
    id: u64,
}

impl Sample {
    fn create(from: &Path, token: u128, label: &str) -> io::Result<Self> {
        let name = format!("Blink-{label}-{token}.txt");
        let data = format!("Blink Copy test {label} {token}\r\n");
        let note = format!("ADS {label} {token}");
        let path = from.join(&name);
        File::create_new(&path)?.write_all(data.as_bytes())?;
        File::create_new(from.join(format!("{name}:blink-note")))?.write_all(note.as_bytes())?;
        let id = identity(&path, data.as_bytes())?;
        Ok(Self {
            name,
            data,
            note,
            id,
        })
    }

    fn check(&self, folder: &Path, original: bool) -> io::Result<()> {
        let path = folder.join(&self.name);
        let id = identity(&path, self.data.as_bytes())?;
        let ads = folder.join(format!("{}:blink-note", self.name));
        if (id == self.id) != original || fs::read(ads)? != self.note.as_bytes() {
            return Err(io::Error::other(format!(
                "ID 또는 ADS 불일치  {}",
                path.display()
            )));
        }
        Ok(())
    }
}

// 0 = initial, 1 = copy only, 2 = copy then move. A redone copy may have a new ID.
fn inspect(from: &Path, to: &Path, files: &[Sample; 4], state: usize) -> io::Result<()> {
    let count = |dir: &Path| fs::read_dir(dir)?.try_fold(0, |n, entry| entry.map(|_| n + 1));
    let actual = (count(from)?, count(to)?);
    let expected = [(4, 0), (4, 2), (2, 4)][state];
    if actual != expected {
        return Err(io::Error::other(format!(
            "파일 수 불일치 (from, to)  예상 {expected:?}  실제 {actual:?}"
        )));
    }
    for file in &files[..2] {
        file.check(from, true)?;
        if state >= 1 {
            file.check(to, false)?;
            let _streams =
                verify::verify_file(&from.join(&file.name), &to.join(&file.name), |_| Ok(()))?;
        }
    }
    for file in &files[2..] {
        file.check(if state == 2 { to } else { from }, true)?;
    }
    println!(
        "확인 완료  from {}개 / to {}개, 파일 ID와 내용, ADS 일치",
        actual.0, actual.1
    );
    Ok(())
}

fn response() -> io::Result<String> {
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Err(io::Error::other("입력 종료"));
    }
    // A redirected Windows PowerShell input pipe can start with a UTF-8 BOM.
    Ok(line.trim_start_matches('\u{feff}').trim().to_owned())
}

pub(super) fn probe(root: &Path, token: u128, record: bool) -> io::Result<()> {
    let from = root.join("from");
    let to = root.join("to");
    fs::create_dir(&from)?;
    fs::create_dir(&to)?;
    let (_from, _to) = (pin(&from)?, pin(&to)?);
    let files = [
        Sample::create(&from, token, "Copy-A")?,
        Sample::create(&from, token, "Copy-B")?,
        Sample::create(&from, token, "Move-A")?,
        Sample::create(&from, token, "Move-B")?,
    ];
    if record {
        println!("시험용 Windows 세션에서만 진행하세요. 실행 취소 및 다시 실행 기록이 바뀝니다.");
        println!("Saetta와 Blink 탐색기 연동을 끈 상태에서 아래 폴더를 탐색기로 여세요.");
        println!("{}", to.display());
        println!("다른 파일 작업을 중단하고 두 건의 시험 작업을 시작하려면 y와 Enter를 누르세요.");
        if !response()?.eq_ignore_ascii_case("y") {
            return Ok(());
        }
    }

    let mode = |job| {
        if record {
            job
        } else {
            Mode::KeepNameWithoutUndo
        }
    };
    {
        let a = from.join(&files[0].name);
        let b = from.join(&files[1].name);
        let _guards = [guard_copy(&a)?, guard_copy(&b)?];
        inspect(&from, &to, &files, 0)?;
        run_many(&[&a, &b], &to, false, mode(Mode::RecordCopy))?;
        inspect(&from, &to, &files, 1)?;
    }
    let a = from.join(&files[2].name);
    let b = from.join(&files[3].name);
    run_many(&[&a, &b], &to, true, mode(Mode::RecordMove))?;
    inspect(&from, &to, &files, 2)?;
    if !record {
        return Ok(());
    }

    println!(
        "각 단계에서 탐색기 메뉴와 직전 시험 작업을 확인하세요. 다른 작업이 섞였거나 불확실하면 중단하세요."
    );
    println!("대상은 이름에 {token}이 있는 파일뿐입니다. 중단하려면 q와 Enter를 누르세요.");
    for (action, key, state) in [
        ("이동 취소 (Move 두 개)", "Ctrl+Z", 1),
        ("복사 취소 (Copy 두 개)", "Ctrl+Z", 0),
        ("복사 다시 실행 (Copy 두 개)", "Ctrl+Y", 1),
        ("이동 다시 실행 (Move 두 개)", "Ctrl+Y", 2),
    ] {
        println!("탐색기에서 {action} 확인 후 {key} 한 번. 작업이 끝나면 여기서 Enter를 누르세요.");
        if !response()?.is_empty() {
            return Ok(());
        }
        inspect(&from, &to, &files, state)?;
    }
    println!("두 작업의 일괄 실행 취소와 다시 실행 후 파일 상태가 모두 일치합니다.");
    Ok(())
}
