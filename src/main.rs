use config::Config;
use log::{error, info};
use reqwest::blocking::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use std::net::Ipv6Addr;
use std::thread;
use std::time::Duration;

mod dns_record;
mod public_ip;

const IPIFY_IPV4_URL: &str = "https://api.ipify.org/";
const IPIFY_IPV6_URL: &str = "https://api64.ipify.org/";
const INFOMANIAK_ZONES_API_URL: &str = "https://api.infomaniak.com/2/zones";

fn create_http_client(api_token: &str) -> Client {
    let mut headers: HeaderMap = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {}", api_token))
            .expect("Failed to create authorization header"),
    );
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("Content-Type: application/json"),
    );
    Client::builder()
        .default_headers(headers)
        .build()
        .expect("Failed to build client")
}

fn main() {
    env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .init();

    let config = Config::builder()
        .add_source(config::Environment::with_prefix(
            "infomaniak_dyndns_wildcard",
        ))
        .build()
        .unwrap();
    let time_between_updates_in_seconds = config
        .get::<u64>("time_between_updates_in_seconds")
        .expect("time_between_updates_in_seconds must be set");
    let api_token = config
        .get_string("infomaniak_api_token")
        .expect("infomaniak_api_token must be set");
    let dns_zone_id = config
        .get_string("dns_zone_id")
        .expect("dns_zone_id must be set");
    let records_name = config
        .get_string("records_name")
        .expect("records_name must be set");
    let ipv6_enabled = config.get_bool("ipv6_enabled").unwrap_or(false);

    let client = create_http_client(&api_token);

    loop {
        update_once(
            &client,
            INFOMANIAK_ZONES_API_URL,
            IPIFY_IPV4_URL,
            IPIFY_IPV6_URL,
            &dns_zone_id,
            &records_name,
            ipv6_enabled,
        );
        thread::sleep(Duration::from_secs(time_between_updates_in_seconds));
    }
}

fn update_once(
    client: &Client,
    zones_api_url: &str,
    ipify_ipv4_url: &str,
    ipify_ipv6_url: &str,
    dns_zone_id: &str,
    records_name: &str,
    ipv6_enabled: bool,
) {
    let public_ipv4 = match public_ip::get_public_ipv4_with_url(client, ipify_ipv4_url) {
        Ok(ip) => {
            info!("Public IPv4: {}", ip);
            ip
        }
        Err(e) => {
            error!("Error retrieving public IPv4: {}", e);
            return;
        }
    };

    let mut public_ipv6: Option<Ipv6Addr> = None;
    if ipv6_enabled {
        match public_ip::get_public_ipv6_with_url(client, ipify_ipv6_url) {
            Ok(ip) => {
                info!("Public IPv6: {}", ip);
                public_ipv6 = Some(ip);
            }
            Err(e) => error!("Error retrieving public IPv6: {}", e),
        }
    }
    // A failed IPv6 lookup only skips the AAAA records for this cycle, the A records are still updated.
    let public_ipv6 = public_ipv6.map(|ip| ip.to_string());

    let dns_records = match dns_record::get_dns_records(client, zones_api_url, dns_zone_id) {
        Ok(records) => {
            info!("Existing DNS record found: {:?}", records);
            records
        }
        Err(e) => {
            error!("Error retrieving DNS records for IPv4: {}", e);
            return;
        }
    };

    for record_name in records_name.split(',') {
        info!("Updating record: {:?}", record_name);
        let mut record_a_found = false;
        let mut record_aaaa_found = false;
        for record in &dns_records {
            if record.source == record_name && record.record_type == "A" {
                info!("Found A record: {:?}", record);
                record_a_found = true;

                if record.target == public_ipv4.to_string() {
                    info!("DNS record for IPv4 is already up to date.");
                } else {
                    info!("Updating DNS record for IPv4...");
                    match dns_record::update_dns_record(
                        client,
                        zones_api_url,
                        &public_ipv4.to_string(),
                        Some(&record.id.to_string()),
                        dns_zone_id,
                        record_name,
                        "A",
                    ) {
                        Ok(result) => info!("Update IPv4 successful: {:?}", result),
                        Err(e) => error!("Error updating DNS for IPv4: {}", e),
                    }
                }
            }
            if let Some(public_ipv6) = &public_ipv6
                && record.source == record_name
                && record.record_type == "AAAA"
            {
                info!("Found AAAA record: {:?}", record);
                record_aaaa_found = true;

                if record.target == *public_ipv6 {
                    info!("DNS record for IPv6 is already up to date.");
                } else {
                    info!("Updating DNS record for IPv6...");
                    match dns_record::update_dns_record(
                        client,
                        zones_api_url,
                        public_ipv6,
                        Some(&record.id.to_string()),
                        dns_zone_id,
                        record_name,
                        "AAAA",
                    ) {
                        Ok(result) => info!("Update IPv6 successful: {:?}", result),
                        Err(e) => error!("Error updating DNS for IPv6: {}", e),
                    }
                }
            }
            if record_a_found && record_aaaa_found {
                break; // No need to check further if both records are found
            }
        }
        if !record_a_found {
            info!("No matching A record found for {}", record_name);
            match dns_record::update_dns_record(
                client,
                zones_api_url,
                &public_ipv4.to_string(),
                None,
                dns_zone_id,
                record_name,
                "A",
            ) {
                Ok(result) => info!("Update IPv4 successful: {:?}", result),
                Err(e) => error!("Error updating DNS for IPv4: {}", e),
            }
        }
        if let Some(public_ipv6) = &public_ipv6
            && !record_aaaa_found
        {
            info!("No matching AAAA record found for {}", record_name);
            match dns_record::update_dns_record(
                client,
                zones_api_url,
                public_ipv6,
                None,
                dns_zone_id,
                record_name,
                "AAAA",
            ) {
                Ok(result) => info!("Update IPv6 successful: {:?}", result),
                Err(e) => error!("Error updating DNS for IPv6: {}", e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::{Matcher, Server};
    use serde_json::json;

    #[test]
    fn test_a_record_is_updated_when_ipv6_lookup_fails() {
        let mut server = Server::new();

        let ipv4_url = format!("{}/ipv4", server.url());
        let ipv6_url = format!("{}/ipv6", server.url());
        let zones_api_url = format!("{}/zones", server.url());

        let ipv4_mock = server
            .mock("GET", "/ipv4")
            .with_status(200)
            .with_body("203.0.113.10")
            .create();

        // api64.ipify.org answers with an IPv4 address when the host has no IPv6 route.
        let ipv6_mock = server
            .mock("GET", "/ipv6")
            .with_status(200)
            .with_body("203.0.113.10")
            .create();

        let records_mock = server
            .mock(
                "GET",
                "/zones/test-zone/records?filter[types][]=A&filter[types][]=AAAA",
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                json!({
                    "data": [{
                        "id": 42,
                        "source": "*",
                        "target": "198.51.100.1",
                        "ttl": 300,
                        "type": "A",
                        "updated_at": 0
                    }]
                })
                .to_string(),
            )
            .create();

        let delete_mock = server
            .mock("DELETE", "/zones/test-zone/records/42")
            .with_status(200)
            .create();

        let create_a_mock = server
            .mock("POST", "/zones/test-zone/records")
            .match_body(Matcher::PartialJson(json!({
                "source": "*",
                "target": "203.0.113.10",
                "type": "A"
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                json!({
                    "data": {
                        "id": 43,
                        "source": "*",
                        "target": "203.0.113.10",
                        "ttl": 300,
                        "type": "A",
                        "updated_at": 0
                    }
                })
                .to_string(),
            )
            .create();

        let create_aaaa_mock = server
            .mock("POST", "/zones/test-zone/records")
            .match_body(Matcher::PartialJson(json!({ "type": "AAAA" })))
            .expect(0)
            .create();

        update_once(
            &Client::new(),
            &zones_api_url,
            &ipv4_url,
            &ipv6_url,
            "test-zone",
            "*",
            true,
        );

        ipv4_mock.assert();
        ipv6_mock.assert();
        records_mock.assert();
        delete_mock.assert();
        create_a_mock.assert();
        create_aaaa_mock.assert();
    }
    #[test]
    fn test_aaaa_record_is_updated_when_ipv6_lookup_succeeds() {
        let mut server = Server::new();

        let ipv4_mock = server
            .mock("GET", "/ipv4")
            .with_status(200)
            .with_body("203.0.113.10")
            .create();

        let ipv6_mock = server
            .mock("GET", "/ipv6")
            .with_status(200)
            .with_body("2001:db8::1")
            .create();

        let records_mock = server
            .mock(
                "GET",
                "/zones/test-zone/records?filter[types][]=A&filter[types][]=AAAA",
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                json!({
                    "data": [
                        {
                            "id": 42,
                            "source": "*",
                            "target": "203.0.113.10",
                            "ttl": 300,
                            "type": "A",
                            "updated_at": 0
                        },
                        {
                            "id": 44,
                            "source": "*",
                            "target": "2001:db8::2",
                            "ttl": 300,
                            "type": "AAAA",
                            "updated_at": 0
                        }
                    ]
                })
                .to_string(),
            )
            .create();

        let delete_mock = server
            .mock("DELETE", "/zones/test-zone/records/44")
            .with_status(200)
            .create();

        let create_aaaa_mock = server
            .mock("POST", "/zones/test-zone/records")
            .match_body(Matcher::PartialJson(json!({
                "source": "*",
                "target": "2001:db8::1",
                "type": "AAAA"
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                json!({
                    "data": {
                        "id": 45,
                        "source": "*",
                        "target": "2001:db8::1",
                        "ttl": 300,
                        "type": "AAAA",
                        "updated_at": 0
                    }
                })
                .to_string(),
            )
            .create();

        let create_a_mock = server
            .mock("POST", "/zones/test-zone/records")
            .match_body(Matcher::PartialJson(json!({ "type": "A" })))
            .expect(0)
            .create();

        update_once(
            &Client::new(),
            &format!("{}/zones", server.url()),
            &format!("{}/ipv4", server.url()),
            &format!("{}/ipv6", server.url()),
            "test-zone",
            "*",
            true,
        );

        ipv4_mock.assert();
        ipv6_mock.assert();
        records_mock.assert();
        delete_mock.assert();
        create_aaaa_mock.assert();
        create_a_mock.assert();
    }
}
