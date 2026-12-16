use std::{
    net::IpAddr,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use hickory_resolver::{
    TokioResolver,
    proto::rr::{Name, RData, Record, rdata::SRV},
};

use super::assets_libs::check_cancelled;

const DEADLINE: Duration = Duration::from_secs(3);
const CANCEL_POLL: Duration = Duration::from_millis(25);

pub(super) fn diagnostic_addresses(hosts: &[&'static str], cancelled: &AtomicBool) -> Result<Vec<Vec<IpAddr>>> {
    check_cancelled(cancelled)?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let deadline = Instant::now() + DEADLINE;
        let resolver = TokioResolver::builder_tokio()?.build()?;
        let mut results = vec![Vec::new(); hosts.len()];
        let mut lookups = tokio::task::JoinSet::new();
        for (index, &host) in hosts.iter().enumerate() {
            let resolver = resolver.clone();
            lookups.spawn(async move {
                let addresses = resolver.lookup_ip(host).await
                    .map(|answer| answer.iter().collect()).unwrap_or_default();
                (index, addresses)
            });
        }
        while !lookups.is_empty() {
            check_cancelled(cancelled)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            if let Ok(Some(Ok((index, addresses)))) =
                tokio::time::timeout(remaining.min(CANCEL_POLL), lookups.join_next()).await
            {
                results[index] = addresses;
            }
        }
        Ok(results)
    })
}

pub(super) fn lookup(query: &str, cancelled: &AtomicBool) -> Result<Option<(String, u16)>> {
    check_cancelled(cancelled)?;
    let deadline = Instant::now() + DEADLINE;
    let name = absolute_name(query)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Initialize the Minecraft DNS lookup")?;
    runtime.block_on(async {
        let resolver = TokioResolver::builder_tokio()
            .context("Read the system DNS configuration")?
            .build()
            .context("Initialize the system DNS resolver")?;
        let mut lookup = std::pin::pin!(resolver.srv_lookup(name));
        loop {
            check_cancelled(cancelled)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("DNS lookup timed out");
            }
            if let Ok(answer) = tokio::time::timeout(remaining.min(CANCEL_POLL), &mut lookup).await
            {
                check_cancelled(cancelled)?;
                return match answer {
                    Ok(answer) => Ok(select_endpoint(answer.answers(), |sum| {
                        rand::random_range(0..=sum)
                    })),
                    Err(error) if error.is_no_records_found() || error.is_nx_domain() => Ok(None),
                    Err(error) => Err(error).context("Resolve Minecraft server SRV records"),
                };
            }
        }
    })
}

fn absolute_name(query: &str) -> Result<Name> {
    let mut name = Name::from_utf8(query).context("Invalid Minecraft server SRV name")?;
    // Do not search any of the system resolver's suffixes.
    name.set_fqdn(true);
    Ok(name)
}

fn select_endpoint(records: &[Record], draw: impl FnOnce(u64) -> u64) -> Option<(String, u16)> {
    let services = records.iter().filter_map(eligible_service);
    let priority = services.clone().map(|service| service.priority).min()?;
    let preferred = services.filter(|service| service.priority == priority);
    let total_weight = preferred
        .clone()
        .map(|service| u64::from(service.weight))
        .sum();
    let threshold = draw(total_weight);

    // Qt orders RFC 2782 records by priority and moves zero weights ahead of
    // positive weights in each group. Only the first draw affects the launch.
    let ordered = preferred
        .clone()
        .filter(|service| service.weight == 0)
        .chain(preferred.filter(|service| service.weight != 0));
    let mut weight = 0;
    for service in ordered {
        weight += u64::from(service.weight);
        if weight >= threshold {
            return Some((
                service.target.to_ascii().trim_end_matches('.').to_owned(),
                service.port,
            ));
        }
    }
    None
}

fn eligible_service(record: &Record) -> Option<&SRV> {
    let RData::SRV(service) = &record.data else {
        return None;
    };
    // A root target declares service unavailable. Reject port zero and names
    // that cannot be used as hostnames before comparing priorities.
    if service.port == 0
        || service.target.is_root()
        || !service.target.iter().all(|label| {
            label.first().is_some_and(u8::is_ascii_alphanumeric)
                && label.last().is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        })
    {
        return None;
    }
    Some(service)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn treats_queries_as_absolute_and_selects_priority_and_weight_like_qt() -> Result<()> {
        let query = absolute_name("_minecraft._tcp.example.invalid")?;
        assert_eq!(query.to_ascii(), "_minecraft._tcp.example.invalid.");
        assert_eq!(
            absolute_name("_minecraft._tcp.bücher.example.invalid")?.to_ascii(),
            "_minecraft._tcp.xn--bcher-kva.example.invalid."
        );
        let record = |target: &str, port, priority, weight| -> Result<Record> {
            Ok(Record::from_rdata(
                query.clone(),
                60,
                RData::SRV(SRV::new(priority, weight, port, Name::from_ascii(target)?)),
            ))
        };
        let records = [
            record(".", 25565, 1, 100)?,
            record("zero.example.invalid.", 0, 1, 100)?,
            record("_invalid.example.invalid.", 25565, 1, 100)?,
            record("backup.example.invalid.", 25565, 20, 100)?,
            record("light.example.invalid.", 25566, 10, 1)?,
            record("heavy.example.invalid.", 25567, 10, 4)?,
            record("unweighted.example.invalid.", 25568, 10, 0)?,
        ];
        assert_eq!(
            select_endpoint(&records[..3], |_| panic!("no usable records")),
            None
        );
        for (draw, host, port) in [
            (0, "unweighted.example.invalid", 25568),
            (1, "light.example.invalid", 25566),
            (2, "heavy.example.invalid", 25567),
            (5, "heavy.example.invalid", 25567),
        ] {
            assert_eq!(
                select_endpoint(&records, |sum| {
                    assert_eq!(sum, 5);
                    draw
                }),
                Some((host.into(), port))
            );
        }
        Ok(())
    }

    #[test]
    fn cancellation_skips_the_system_resolver() {
        let result = lookup("_minecraft._tcp.example.invalid", &AtomicBool::new(true));
        assert!(result.is_err());
    }
}
