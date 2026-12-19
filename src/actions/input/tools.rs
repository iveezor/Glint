use super::{copy, refresh, set_input, Job, Outcome, Page};
use crate::{
    suite::{palette::dev_hub::*, FeatureId::F35DevCommandHub as HUB},
    App,
};

#[derive(Default)]
pub(super) struct Hub {
    answer: Option<(String, String)>,
    local: Option<Job<(Vec<ListeningPort>, Vec<WslDistroInfo>)>>,
    docker: Option<Job<Vec<DockerContainer>>>,
    error: Option<String>,
    docker_error: Option<String>,
}

fn scan(app: &mut App) -> Outcome {
    if app.actions.input.tools.local.is_some() {
        return Err("Already checking local services".into());
    }
    app.actions.input.tools.error = None;
    app.actions.input.tools.local = Some(Job::start(&app.suite.bus, |_| {
        Ok((list_listening_tcp_ports(), probe_wsl_distros()))
    })?);
    Ok(String::new())
}

pub(super) fn tick(app: &mut App) {
    if !app.suite.config.is_enabled(HUB) {
        app.actions.input.tools = Hub::default();
        return;
    }
    if !super::active(app, HUB) {
        app.actions.input.tools.answer = None;
    }
    let state = &mut app.actions.input.tools;
    let dev = &mut app.suite.palette.dev_hub;
    let mut update = false;
    if let Some(result) = Job::take(&mut state.local) {
        update = true;
        match result {
            Ok((ports, wsl)) => {
                dev.ports = ports;
                dev.wsl_distros = wsl;
            }
            Err(e) => state.error = Some(e),
        }
    }
    if let Some(result) = Job::take(&mut state.docker) {
        update = true;
        dev.docker_available = result.is_ok();
        match result {
            Ok(rows) => dev.containers = rows,
            Err(e) => {
                dev.containers.clear();
                state.docker_error = Some(e);
            }
        }
    }
    if update {
        refresh(app, HUB);
    }
}

fn matches_filter(filter: &str, values: &[&str]) -> bool {
    filter.is_empty()
        || values
            .iter()
            .any(|v| v.to_ascii_lowercase().contains(filter))
}

pub(super) fn page(app: &mut App, input: &str) -> Page {
    if !super::active(app, HUB) && app.actions.input.tools.local.is_none() {
        if let Err(e) = scan(app) {
            app.actions.input.tools.error = Some(e);
        }
    }
    let state = &mut app.actions.input.tools;
    let dev = &app.suite.palette.dev_hub;
    let summary = if let Some(e) = &state.error {
        e.clone()
    } else if state.local.is_some() {
        "Checking TCP listeners and WSL…".into()
    } else {
        format!(
            "{} TCP listeners · {} registered WSL distributions",
            dev.ports.len(),
            dev.wsl_distros.len()
        )
    };
    let mut page = Page::new(
        summary,
        "Filter by port, process, Docker, WSL or try uuid, base64, epoch",
    );
    let filter = input.trim().trim_start_matches(':').to_ascii_lowercase();
    if !input.is_empty() {
        if state.answer.as_ref().is_none_or(|(q, _)| q != input) {
            state.answer = eval_dev_util(input).map(|ans| (input.to_owned(), ans.copy_text));
        }
        if let Some((_, value)) = &state.answer {
            page.row(1, value.replace('\n', " "), "Copy the complete result");
            return page;
        }
    } else {
        state.answer = None;
    }
    let controls = filter.is_empty();
    if controls {
        page.row(
            2,
            "Refresh listeners and WSL",
            "Read Windows TCP tables and registered distributions",
        );
    }
    if matches_filter(&filter, &["docker", "container"]) {
        let status = if state.docker.is_some() {
            "Waiting for Docker Engine…".into()
        } else if let Some(e) = &state.docker_error {
            format!("Unavailable · {e}")
        } else if dev.docker_available {
            format!("{} containers · Refresh", dev.containers.len())
        } else {
            "List running and stopped containers via the local pipe".into()
        };
        page.row(3, "Inspect Docker Engine", status);
    }
    if dev.wsl_distros.is_empty() && state.local.is_none() && matches_filter(&filter, &["wsl"]) {
        page.row(
            2,
            "No WSL distributions found",
            "Check the current user's registrations again",
        );
    }
    for (i, wsl) in dev.wsl_distros.iter().enumerate() {
        if matches_filter(&filter, &["wsl", &wsl.name]) {
            let default = if wsl.is_default { " · Default" } else { "" };
            page.row(
                100 + i as u32,
                format!("WSL {} · {}{default}", wsl.version, wsl.name),
                "Copy the distribution name",
            );
        }
    }
    for (i, docker) in dev.containers.iter().enumerate() {
        if matches_filter(
            &filter,
            &[
                "docker",
                "container",
                &docker.image,
                &docker.name,
                &docker.state,
            ],
        ) {
            page.row(
                100_000 + i as u32,
                format!("{} · {}", docker.name, docker.state),
                format!("Copy ID · {} · {}", docker.image, docker.status),
            );
        }
    }
    for (i, port) in dev.ports.iter().enumerate() {
        if matches_filter(
            &filter,
            &[
                &port.port.to_string(),
                &port.process_name,
                &port.pid.to_string(),
                &port.bind_addr,
            ],
        ) {
            page.row(
                200_000 + i as u32,
                format!(":{}   {} · PID {}", port.port, port.process_name, port.pid),
                format!("Copy address · {}", address(port)),
            );
        }
    }
    if page.rows.is_empty() {
        page.row(
            2,
            "No match · Refresh",
            "Filter by port number, executable or PID",
        );
    }
    page
}

fn address(p: &ListeningPort) -> String {
    match p.bind_addr.as_str() {
        "0.0.0.0" | "::" => format!("localhost:{}", p.port),
        _ if p.is_ipv6 => format!("[{}]:{}", p.bind_addr, p.port),
        _ => format!("{}:{}", p.bind_addr, p.port),
    }
}

fn copy_answer(app: &App, input: &str) -> Outcome {
    let (_, value) = app
        .actions
        .input
        .tools
        .answer
        .as_ref()
        .filter(|(q, _)| q == input)
        .ok_or("Refresh the result")?;
    copy(value)
}

pub(super) fn run(app: &mut App, key: u32, input: &str) -> Outcome {
    let dev = &app.suite.palette.dev_hub;
    match key {
        1 => copy_answer(app, input),
        2 => scan(app),
        3 => {
            let state = &mut app.actions.input.tools;
            if state.docker.is_some() {
                return Err("Docker Engine has not replied yet".into());
            }
            state.docker_error = None;
            state.docker = Some(Job::start(&app.suite.bus, |_| list_docker_containers())?);
            set_input(app, "docker".into());
            Ok(String::new())
        }
        100..100_000 => copy(
            &dev.wsl_distros
                .get((key - 100) as usize)
                .ok_or("Refresh WSL")?
                .name,
        ),
        100_000..200_000 => copy(
            &dev.containers
                .get((key - 100_000) as usize)
                .ok_or("Refresh Docker")?
                .id,
        ),
        200_000.. => copy(&address(
            dev.ports
                .get((key - 200_000) as usize)
                .ok_or("Refresh ports")?,
        )),
        _ => Err("Select a result".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_non_loopback_listener_keeps_its_actual_address() {
        let p = ListeningPort {
            port: 8080,
            pid: 100,
            process_name: "my-app.exe".into(),
            framework_hint: String::new(),
            is_ipv6: true,
            is_localhost_accessible: false,
            bind_addr: "fd00::1".into(),
        };
        assert_eq!(address(&p), "[fd00::1]:8080");
        assert!(matches_filter("8080", &[&p.port.to_string()]));
    }
}
