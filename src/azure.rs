//! Natural voices from Azure AI Speech (Microsoft's official text-to-speech service, the same
//! neural voices Edge and Copilot use). Needs the user's own Speech key and region; the free
//! tier covers 500,000 characters a month.

use std::io::Read;

/// (voice id, label)
pub const EN_VOICES: &[(&str, &str)] = &[
    ("en-US-AvaMultilingualNeural", "Ava (warm, female)"),
    ("en-US-AndrewMultilingualNeural", "Andrew (warm, male)"),
    ("en-US-EmmaMultilingualNeural", "Emma (cheerful, female)"),
    ("en-US-BrianMultilingualNeural", "Brian (casual, male)"),
    ("en-US-JennyNeural", "Jenny (friendly, female)"),
    ("en-US-GuyNeural", "Guy (friendly, male)"),
];

/// Hebrew voices. "" means: let the English voice speak Hebrew too (multilingual voices can).
pub const HE_VOICES: &[(&str, &str)] = &[
    ("he-IL-HilaNeural", "Hila (female)"),
    ("he-IL-AvriNeural", "Avri (male)"),
    ("", "Same voice as English"),
];

pub fn load_key() -> Option<String> {
    crate::secret::load("azure-speech-key")
}

pub fn save_key(key: &str) -> Result<(), String> {
    crate::secret::save("azure-speech-key", key)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

pub fn has_hebrew(s: &str) -> bool {
    s.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c))
}

pub struct Request<'a> {
    pub key: &'a str,
    pub region: &'a str,
    pub voice_en: &'a str,
    pub voice_he: &'a str,
    /// Piper-style length scale: 1.0 normal, smaller is faster.
    pub length_scale: f32,
}

fn ssml(r: &Request, text: &str) -> String {
    let hebrew = has_hebrew(text);
    let rate = ((1.0 / r.length_scale.clamp(0.6, 1.6) - 1.0) * 100.0).round() as i32;
    let body = format!("<prosody rate='{rate:+}%'>{}</prosody>", xml_escape(text));
    if hebrew && !r.voice_he.is_empty() {
        format!(
            "<speak version='1.0' xml:lang='he-IL' xmlns='http://www.w3.org/2001/10/synthesis'><voice name='{}'>{body}</voice></speak>",
            r.voice_he
        )
    } else if hebrew {
        format!(
            "<speak version='1.0' xml:lang='en-US' xmlns='http://www.w3.org/2001/10/synthesis'><voice name='{}'><lang xml:lang='he-IL'>{body}</lang></voice></speak>",
            r.voice_en
        )
    } else {
        format!(
            "<speak version='1.0' xml:lang='en-US' xmlns='http://www.w3.org/2001/10/synthesis'><voice name='{}'>{body}</voice></speak>",
            r.voice_en
        )
    }
}

/// Speaks `text`; audio arrives in pieces (24 kHz mono) through `chunk`, so playback can start
/// before the whole sentence is ready. Returning false from `chunk` stops early.
pub fn synth(r: &Request, text: &str, chunk: &mut dyn FnMut(Vec<f32>) -> bool) -> Result<(), String> {
    let region = r.region.trim().to_lowercase().replace(' ', "");
    let url = format!("https://{region}.tts.speech.microsoft.com/cognitiveservices/v1");
    let resp = ureq::post(&url)
        .header("Ocp-Apim-Subscription-Key", r.key.trim())
        .header("Content-Type", "application/ssml+xml")
        .header("X-Microsoft-OutputFormat", "raw-24khz-16bit-mono-pcm")
        .header("User-Agent", "companion-rs")
        .config()
        .http_status_as_error(false)
        .build()
        .send(ssml(r, text).as_bytes());
    let resp = resp.map_err(|e| format!("Couldn't reach Azure ({region}): {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(match status {
            401 | 403 => "Azure didn't accept the Speech key (check the key and region in Settings).".to_string(),
            429 => "Azure's voice limit was reached for now.".to_string(),
            404 => format!("\"{region}\" isn't an Azure region I can reach (check Settings)."),
            s => format!("Azure voice error {s}."),
        });
    }
    let mut rd = resp.into_body().into_reader();
    let mut buf = vec![0u8; 9600]; // 0.2 s
    let mut carry: Option<u8> = None;
    loop {
        let n = rd.read(&mut buf).map_err(|e| format!("Azure voice cut off: {e}"))?;
        if n == 0 {
            break;
        }
        let mut bytes: Vec<u8> = carry.take().into_iter().collect();
        bytes.extend_from_slice(&buf[..n]);
        if bytes.len() % 2 == 1 {
            carry = bytes.pop();
        }
        let samples: Vec<f32> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        if !chunk(samples) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ssml_picks_voice() {
        let r = Request { key: "", region: "x", voice_en: "en-US-AvaMultilingualNeural", voice_he: "he-IL-HilaNeural", length_scale: 1.0 };
        assert!(ssml(&r, "שלום & hi").contains("he-IL-HilaNeural"));
        assert!(ssml(&r, "שלום & hi").contains("&amp;"));
        assert!(ssml(&r, "hello").contains("AvaMultilingual"));
        let r2 = Request { voice_he: "", ..r };
        assert!(ssml(&r2, "שלום").contains("<lang xml:lang='he-IL'>"));
    }
}
