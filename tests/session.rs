//! The AGI protocol, against scripted replies.

use std::time::Duration;

use laravel_agi::agi::{Agi, AgiError, FakeAgi};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};

const HEADERS: &str = "agi_network: yes\nagi_network_script: test\n\n";

async fn connect(replies: &str) -> (Agi, DuplexStream) {
    let (handler, mut asterisk) = tokio::io::duplex(64 * 1024);
    asterisk.write_all(format!("{HEADERS}{replies}").as_bytes()).await.unwrap();
    let (reader, writer) = tokio::io::split(handler);

    (Agi::connect(reader, writer).await.unwrap(), asterisk)
}

async fn sent(agi: Agi, mut asterisk: DuplexStream) -> String {
    drop(agi);
    let mut sent = String::new();
    asterisk.read_to_string(&mut sent).await.unwrap();
    sent
}

#[tokio::test]
async fn quotes_arguments() {
    let (mut agi, asterisk) = connect(&"200 result=1\n".repeat(3)).await;

    agi.set_variable("NAME", r#"Ann "A\B" Ñ"#).await.unwrap();
    agi.set_variable("EMPTY", "").await.unwrap();
    agi.set_variable("PLAIN", 42).await.unwrap();

    assert_eq!(
        sent(agi, asterisk).await,
        "SET VARIABLE NAME \"Ann \\\"A\\\\B\\\" Ñ\"\nSET VARIABLE EMPTY \"\"\nSET VARIABLE PLAIN 42\n"
    );
}

#[tokio::test]
async fn refuses_arguments_that_would_become_other_commands() {
    let (mut agi, asterisk) = connect("200 result=1\n").await;

    let injected = agi.set_variable("NAME", "x\nHANGUP").await;
    assert!(matches!(injected, Err(AgiError::InvalidArgument(_))));
    let too_long = agi.set_variable("NAME", "x".repeat(3000)).await;
    assert!(matches!(too_long, Err(AgiError::InvalidArgument(_))));

    agi.set_variable("NAME", "x").await.unwrap();
    assert_eq!(sent(agi, asterisk).await, "SET VARIABLE NAME x\n");
}

#[tokio::test]
async fn reads_digits() {
    let (mut agi, _asterisk) =
        connect("200 result=0042\n200 result=1*5\n200 result= (timeout)\n200 result=35\n200 result=0\n").await;
    let second = Duration::from_secs(1);

    assert_eq!(agi.get_data("pin", second, 4).await.unwrap().digits, "0042");
    assert_eq!(agi.get_data("pin", second, 4).await.unwrap().digits, "1*5");
    let none = agi.get_data("pin", second, 4).await.unwrap();
    assert!(none.digits.is_empty() && none.timed_out);
    assert_eq!(agi.wait_for_digit(second).await.unwrap(), Some('#'));
    assert_eq!(agi.wait_for_digit(second).await.unwrap(), None);
}

#[tokio::test]
async fn a_hangup_notice_does_not_shift_the_replies() {
    let (mut agi, _asterisk) = connect("HANGUP\n200 result=-1\n200 result=1 (kept)\n511 Not Permitted\n").await;

    assert!(matches!(agi.stream_file("welcome", "").await, Err(AgiError::Hangup)));
    assert!(agi.is_hung_up());
    assert_eq!(agi.get_variable("NAME").await.unwrap().as_deref(), Some("kept"));
    assert!(agi.answer().await.unwrap_err().is_hangup());
}

#[tokio::test]
async fn tells_a_failed_command_from_a_hangup() {
    // Without a notice, as with AGISIGHUP=no, the next command shows whether the caller is there...
    let (mut agi, asterisk) = connect("200 result=-1\n200 result=0\n200 result=-1\n511 Not Permitted\n").await;

    assert!(matches!(agi.stream_file("missing", "").await, Err(AgiError::Failed(_))));
    assert!(matches!(agi.stream_file("welcome", "").await, Err(AgiError::Hangup)));
    assert_eq!(
        sent(agi, asterisk).await,
        "STREAM FILE missing \"\"\nWAIT FOR DIGIT 0\nSTREAM FILE welcome \"\"\nWAIT FOR DIGIT 0\n"
    );
}

#[tokio::test]
async fn an_abandoned_command_does_not_shift_the_replies() {
    let (mut agi, mut asterisk) = connect("").await;

    let abandoned = tokio::time::timeout(Duration::from_millis(20), agi.wait_for_digit(Duration::from_secs(9))).await;
    assert!(abandoned.is_err());

    asterisk.write_all(b"200 result=53\n200 result=1 (next)\n").await.unwrap();
    assert_eq!(agi.get_variable("NAME").await.unwrap().as_deref(), Some("next"));
}

#[tokio::test]
async fn ends_when_asterisk_disconnects() {
    let (mut agi, asterisk) = connect("").await;
    drop(asterisk);

    assert!(agi.answer().await.is_err());
    assert!(matches!(agi.answer().await, Err(AgiError::Disconnected | AgiError::Io(_))));
}

#[tokio::test]
async fn the_fake_plays_a_call() {
    let fake = FakeAgi::new()
        .with("agi_callerid", "8095550100")
        .enters("GET DATA pin", "0042")
        .presses("STREAM FILE menu", '1')
        .presses("STREAM FILE menu", '2')
        .variable("LANG", "es")
        .hangs_up_on("STREAM FILE bye");
    let mut agi = fake.agi();

    assert_eq!(agi.request().caller_id(), Some("8095550100"));
    assert_eq!(agi.get_data("pin", Duration::from_secs(5), 4).await.unwrap().digits, "0042");
    assert_eq!(agi.stream_file("menu", "12").await.unwrap(), Some('1'));
    assert_eq!(agi.stream_file("menu", "12").await.unwrap(), Some('2'));
    assert_eq!(agi.stream_file("menu", "12").await.unwrap(), Some('2'));
    assert_eq!(agi.get_variable("LANG").await.unwrap().as_deref(), Some("es"));
    assert_eq!(agi.get_variable("OTHER").await.unwrap(), None);
    assert!(agi.stream_file("bye", "").await.unwrap_err().is_hangup());

    fake.assert_sent("GET DATA pin 5000 4").assert_not_sent("ANSWER");
}

#[tokio::test]
async fn sends_one_command_at_a_time() {
    let (handler, asterisk) = tokio::io::duplex(1024);
    let (reader, writer) = tokio::io::split(handler);
    let (from_handler, mut to_handler) = tokio::io::split(asterisk);
    to_handler.write_all(HEADERS.as_bytes()).await.unwrap();

    let call = tokio::spawn(async move {
        let mut agi = Agi::connect(reader, writer).await.unwrap();
        agi.go_to("default", "200", "1").await
    });

    let mut commands = BufReader::new(from_handler).lines();
    for expected in ["SET CONTEXT default", "SET EXTENSION 200", "SET PRIORITY 1"] {
        assert_eq!(commands.next_line().await.unwrap().unwrap(), expected);
        to_handler.write_all(b"200 result=0\n").await.unwrap();
    }
    call.await.unwrap().unwrap();
}
