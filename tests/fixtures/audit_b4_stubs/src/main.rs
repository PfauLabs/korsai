use serde_json::{Value, json};

#[derive(Debug)]
pub struct Receipt {
    pub id: String,
    pub status: String,
    pub amount: u64,
    pub tags: Vec<String>,
    pub note: Option<String>,
}

#[derive(Debug)]
pub struct SyncStatus {
    pub ok: bool,
    pub message: String,
    pub count: u32,
}

pub struct Client {
    pub label: String,
}

// Positive cases: pure constant struct literals & `json!({...})` with placeholder markers.
impl Client {
    pub fn build_receipt(&self, _amount: u64, _card: &str) -> Result<Receipt, String> {
        // TODO: wire payment gateway
        Ok(Receipt {
            id: String::from("mock-1"),
            status: "pending".into(),
            amount: 0,
            tags: vec![],
            note: None,
        })
    }

    pub fn sync_remote(&self, _endpoint: &str) -> SyncStatus {
        SyncStatus {
            ok: true,
            message: "not implemented".to_string(),
            count: 0,
        }
    }

    pub fn fetch_profile(&self, _user_id: u64) -> Result<Value, String> {
        // Placeholder until user service exists
        Ok(json!({
            "id": 0,
            "name": "guest",
            "active": true,
            "roles": ["viewer"],
            "meta": null
        }))
    }

    pub fn query_metrics(&self, _metric: &str) -> Value {
        json!({
            "status": "not yet implemented",
            "points": []
        })
    }
}

// Negative cases: missing marker, loose phrase without comment, param/self read, or `Err`.
impl Client {
    pub fn default_status(&self, _id: u64) -> SyncStatus {
        SyncStatus {
            ok: true,
            message: "ok for now".to_string(),
            count: 0,
        }
    }

    pub fn echo_status(&self, msg: &str) -> SyncStatus {
        // TODO: enrich with server data
        SyncStatus {
            ok: true,
            message: msg.to_string(),
            count: 0,
        }
    }

    pub fn service_status(&self, _id: u64) -> SyncStatus {
        // TODO: filter by id
        SyncStatus {
            ok: true,
            message: self.label.clone(),
            count: 0,
        }
    }

    pub fn render_user(&self, name: &str) -> Value {
        // TODO: add more fields
        json!({
            "name": name,
            "ok": true
        })
    }

    pub fn static_info(&self, _req: &str) -> Value {
        json!({
            "note": "cached for now",
            "version": 1
        })
    }

    pub fn unsupported_op(&self, _x: u32) -> Result<SyncStatus, String> {
        Err("not implemented".to_string())
    }
}

fn main() {
    let client = Client {
        label: "prod".to_owned(),
    };
    println!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        client.build_receipt(10, "4242"),
        client.sync_remote("https://example.test"),
        client.fetch_profile(1),
        client.query_metrics("cpu"),
        client.default_status(1),
        client.echo_status("hi"),
        client.service_status(1),
        client.render_user("alice"),
        client.static_info("v1"),
        client.unsupported_op(1),
    );
}
