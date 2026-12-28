//! The AMI client, against a small manager server.

use std::time::Duration;

use laravel_agi::AmiConfig;
use laravel_agi::ami::{Action, Ami, AmiError, Message, Response};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Accept connections whose secret is "secret", and answer each action by its name.
async fn manager() -> AmiConfig {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(converse(stream));
        }
    });

    AmiConfig {
        host: "127.0.0.1".into(),
        port,
        username: "laravel".into(),
        secret: "secret".into(),
        timeout: Duration::from_secs(1).into(),
    }
}

async fn converse(mut stream: TcpStream) {
    let (reader, mut writer) = stream.split();
    let mut lines = BufReader::new(reader).lines();
    writer.write_all(b"Asterisk Call Manager/11.0.0\r\n").await.unwrap();

    let mut fields: Vec<(String, String)> = Vec::new();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some((name, value)) = line.split_once(": ") {
            fields.push((name.to_owned(), value.to_owned()));
            continue;
        }

        let message = Message::new(std::mem::take(&mut fields));
        let get = |name: &str| message.get(name).unwrap_or_default().to_owned();
        let id = get("ActionID");
        let reply = match get("Action").as_str() {
            "Challenge" => format!("Response: Success\r\nActionID: {id}\r\nChallenge: 1234\r\n\r\n"),
            "Login" if get("Key") == key() => {
                let events = if get("Events") == "on" { "Event: FullyBooted\r\nStatus: ok\r\n\r\n" } else { "" };
                format!("Response: Success\r\nActionID: {id}\r\n\r\n{events}")
            }
            "Login" => format!("Response: Error\r\nActionID: {id}\r\nMessage: Authentication failed\r\n\r\n"),
            "Command" => format!("Response: Success\r\nActionID: {id}\r\nOutput: one\r\nOutput:   two\r\n\r\n"),
            "List" => format!(
                "Response: Success\r\nActionID: {id}\r\nEventList: start\r\n\r\n\
                 Event: Item\r\nActionID: {id}\r\nName: a\r\n\r\nEvent: Other\r\n\r\n\
                 Event: Item\r\nActionID: {id}\r\nName: b\r\n\r\n\
                 Event: ListComplete\r\nActionID: {id}\r\nEventList: Complete\r\n\r\n"
            ),
            "Silence" => continue,
            "Close" => return,
            "CloseAfter" => {
                writer.write_all(format!("Response: Success\r\nActionID: {id}\r\n\r\n").as_bytes()).await.unwrap();
                return;
            }
            "Echo" => format!("Response: Success\r\nActionID: {id}\r\nValue: {}\r\n\r\n", get("Value")),
            _ => format!("Response: Error\r\nActionID: {id}\r\nMessage: Invalid\r\n\r\n"),
        };
        writer.write_all(reply.as_bytes()).await.unwrap();
    }
}

fn key() -> String {
    use md5::{Digest as _, Md5};
    Md5::digest(b"1234secret").iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn sends_actions_and_reads_their_results() {
    let ami = Ami::new(manager().await);

    let echo = ami.send(Action::new("Echo").with("Value", "a: b")).await.unwrap();
    assert_eq!(echo.get("value"), Some("a: b"));
    assert_eq!(ami.command("core show version").await.unwrap(), "one\n  two");

    let list = ami.send(Action::new("List")).await.unwrap();
    assert_eq!(list.events.iter().filter_map(|event| event.get("Name")).collect::<Vec<_>>(), ["a", "b"]);

    let error = ami.send(Action::new("Nope")).await.unwrap_err();
    assert_eq!(error.to_string(), "the AMI action `Nope` failed: Invalid");
    assert!(ami.send(Action::new("Echo")).await.is_ok());
}

#[tokio::test]
async fn connects_again_without_repeating_an_action() {
    let ami = Ami::new(manager().await);

    // Closed while idle: the next action gets a new connection...
    ami.send(Action::new("CloseAfter")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    ami.send(Action::new("Echo")).await.unwrap();

    // Closed during an action: it may have run, so the caller decides...
    assert!(matches!(ami.send(Action::new("Close")).await, Err(AmiError::Disconnected(_))));
    ami.send(Action::new("Echo")).await.unwrap();

    assert!(matches!(ami.send(Action::new("Silence")).await, Err(AmiError::TimedOut)));
    ami.send(Action::new("Echo")).await.unwrap();
}

#[tokio::test]
async fn reports_why_it_cannot_connect() {
    let mut config = manager().await;
    config.secret = "wrong".into();
    let error = Ami::new(config.clone()).send(Action::new("Ping")).await.unwrap_err();
    assert_eq!(error.to_string(), "the Asterisk manager rejected the login: Authentication failed");

    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    config.port = unused;
    let error = Ami::new(config.clone()).send(Action::new("Ping")).await.unwrap_err();
    assert!(matches!(error, AmiError::Connect { .. }));
    assert!(!format!("{config:?}").contains("wrong"));
}

#[tokio::test]
async fn receives_events() {
    let mut events = Ami::new(manager().await).events().await.unwrap();

    let event = events.next().await.unwrap();
    assert_eq!(event.get("Event"), Some("FullyBooted"));
    assert_eq!(event.get("Status"), Some("ok"));
}

#[tokio::test]
async fn the_fake_records_actions() {
    let ami = Ami::fake().respond(
        "Originate",
        Response { message: Message::new([("Response", "Success"), ("Uniqueid", "7")]), events: Vec::new() },
    );

    let response = ami.send(Action::new("Originate").with("Channel", "PJSIP/100")).await.unwrap();
    ami.send(Action::new("Ping")).await.unwrap();

    assert_eq!(response.get("Uniqueid"), Some("7"));
    assert_eq!(ami.sent()[0].get("Channel"), Some("PJSIP/100"));
    assert_eq!(ami.sent()[1].name(), "Ping");
}
