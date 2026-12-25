//! Provider auth descriptors, porting the auth tables of \`packages/ai/src/providers/*.ts\`.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::auth::context::AuthContext;
use crate::auth::credential_store::AuthError;
use crate::auth::env_api_keys::{
	ANTHROPIC_API_KEY_ENV, ANTHROPIC_AUTH_TOKEN_ENV, ANTHROPIC_FEDERATION_RULE_ID_ENV,
	ANTHROPIC_IDENTITY_TOKEN_FILE_ENV, ANTHROPIC_OAUTH_TOKEN_ENV, ANTHROPIC_ORGANIZATION_ID_ENV,
	ANTHROPIC_SERVICE_ACCOUNT_ID_ENV, ANTHROPIC_WORKSPACE_ID_ENV, get_api_key_env_vars,
};
use crate::auth::helpers::{OAuthFlowAuth, ambient_api_key_auth, env_api_key_auth};
use crate::auth::types::{
	ApiKeyAuth, ApiKeyCredential, AuthEvent, AuthInfoLink, AuthInteraction, AuthPrompt, AuthResult, AuthSelectOption,
	ModelAuth, OAuthAuth, OAuthCredential, ProviderAuth,
};
use crate::providers::cloudflare_auth::{
	CLOUDFLARE_ACCOUNT_ID, CLOUDFLARE_API_KEY, CLOUDFLARE_GATEWAY_ID, CloudflareAuthKind,
};
use crate::types::ProviderEnv;

fn aborted_if(cancel: &CancellationToken) -> Result<(), AuthError> {
	if cancel.is_cancelled() {
		return Err(AuthError::Aborted);
	}
	Ok(())
}

async fn env_checked(
	ctx: &dyn AuthContext,
	name: &str,
	cancel: &CancellationToken,
) -> Result<Option<String>, AuthError> {
	aborted_if(cancel)?;
	let value = ctx.env(name).await;
	aborted_if(cancel)?;
	Ok(value)
}

fn nonempty(value: Option<String>) -> Option<String> {
	value.filter(|value| !value.is_empty())
}

struct AnthropicApiKeyAuth;

#[async_trait]
impl ApiKeyAuth for AnthropicApiKeyAuth {
	fn name(&self) -> &str {
		"Anthropic API key"
	}

	fn env_vars(&self) -> Vec<String> {
		vec![
			String::from(ANTHROPIC_AUTH_TOKEN_ENV),
			String::from(ANTHROPIC_OAUTH_TOKEN_ENV),
			String::from(ANTHROPIC_API_KEY_ENV),
		]
	}

	fn has_login(&self) -> bool {
		true
	}

	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		let cancel = interaction.signal();
		aborted_if(&cancel)?;
		let key = interaction
			.prompt(AuthPrompt::Secret {
				signal: None,
				message: String::from("Enter Anthropic API key"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		aborted_if(&cancel)?;
		Ok(ApiKeyCredential {
			key: Some(key),
			env: None,
		})
	}

	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		aborted_if(cancel)?;
		if let Some(key) = credential
			.and_then(|credential| credential.key.as_ref())
			.filter(|key| !key.is_empty())
		{
			return Ok(Some(AuthResult {
				auth: ModelAuth {
					api_key: Some(key.clone()),
					..ModelAuth::default()
				},
				env: credential.and_then(|credential| credential.env.clone()),
				source: Some(String::from("stored credential")),
			}));
		}
		if let Some(auth_token) = env_checked(ctx, ANTHROPIC_AUTH_TOKEN_ENV, cancel).await? {
			if !auth_token.is_empty() {
				let mut headers = BTreeMap::new();
				headers.insert(String::from("Authorization"), Some(format!("Bearer {auth_token}")));
				return Ok(Some(AuthResult {
					auth: ModelAuth {
						headers: Some(headers),
						..ModelAuth::default()
					},
					env: None,
					source: Some(String::from(ANTHROPIC_AUTH_TOKEN_ENV)),
				}));
			}
		}
		for env_var in [ANTHROPIC_OAUTH_TOKEN_ENV, ANTHROPIC_API_KEY_ENV] {
			if let Some(api_key) = env_checked(ctx, env_var, cancel).await? {
				if !api_key.is_empty() {
					return Ok(Some(AuthResult {
						auth: ModelAuth {
							api_key: Some(api_key),
							..ModelAuth::default()
						},
						env: None,
						source: Some(env_var.to_string()),
					}));
				}
			}
		}
		let mut federation = ProviderEnv::new();
		for env_var in [
			ANTHROPIC_FEDERATION_RULE_ID_ENV,
			ANTHROPIC_ORGANIZATION_ID_ENV,
			ANTHROPIC_IDENTITY_TOKEN_FILE_ENV,
		] {
			let Some(value) = nonempty(env_checked(ctx, env_var, cancel).await?) else {
				return Ok(None);
			};
			federation.insert(env_var.to_string(), value);
		}
		for env_var in [ANTHROPIC_SERVICE_ACCOUNT_ID_ENV, ANTHROPIC_WORKSPACE_ID_ENV] {
			if let Some(value) = nonempty(env_checked(ctx, env_var, cancel).await?) {
				federation.insert(env_var.to_string(), value);
			}
		}
		Ok(Some(AuthResult {
			auth: ModelAuth::default(),
			env: Some(federation),
			source: Some(String::from("workload identity federation")),
		}))
	}
}

struct BedrockApiKeyAuth;

#[async_trait]
impl ApiKeyAuth for BedrockApiKeyAuth {
	fn name(&self) -> &str {
		"AWS credentials or bearer token"
	}

	fn has_login(&self) -> bool {
		true
	}

	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		let cancel = interaction.signal();
		aborted_if(&cancel)?;
		let method = interaction
			.prompt(AuthPrompt::Select {
				signal: None,
				message: String::from("Select Amazon Bedrock authentication method:"),
				options: vec![
					AuthSelectOption {
						id: String::from("bearer-token"),
						label: String::from("Bearer token"),
						description: None,
					},
					AuthSelectOption {
						id: String::from("aws-profile"),
						label: String::from("AWS profile"),
						description: None,
					},
					AuthSelectOption {
						id: String::from("credential-chain"),
						label: String::from("Existing AWS credential chain"),
						description: None,
					},
				],
				default: None,
			})
			.await
			.map_err(AuthError::Message)?;
		aborted_if(&cancel)?;
		if method == "bearer-token" {
			let key = interaction
				.prompt(AuthPrompt::Secret {
					signal: None,
					message: String::from("Enter Amazon Bedrock bearer token"),
					placeholder: None,
				})
				.await
				.map_err(AuthError::Message)?;
			return Ok(ApiKeyCredential {
				key: Some(key),
				env: None,
			});
		}
		interaction.notify(AuthEvent::Info {
			message: String::from("Amazon Bedrock supports AWS profiles, IAM credentials, and role-based credentials."),
			links: vec![AuthInfoLink {
				url: String::from("https://docs.aws.amazon.com/sdkref/latest/guide/standardized-credentials.html"),
				label: Some(String::from("AWS credential provider chain")),
			}],
		});
		if method == "aws-profile" {
			let profile = interaction
				.prompt(AuthPrompt::Text {
					signal: None,
					message: String::from("Enter AWS profile name"),
					placeholder: None,
				})
				.await
				.map_err(AuthError::Message)?;
			let mut env = ProviderEnv::new();
			env.insert(String::from("AWS_PROFILE"), profile);
			return Ok(ApiKeyCredential {
				key: None,
				env: Some(env),
			});
		}
		if method != "credential-chain" {
			return Err(AuthError::Message(format!(
				"Unknown Amazon Bedrock auth method: {method}"
			)));
		}
		let _ = interaction
			.prompt(AuthPrompt::Text {
				signal: None,
				message: String::from("Configure AWS credentials, then press Enter to continue"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		Ok(ApiKeyCredential { key: None, env: None })
	}

	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		aborted_if(cancel)?;
		if let Some(key) = credential
			.and_then(|credential| credential.key.as_ref())
			.filter(|key| !key.is_empty())
		{
			return Ok(Some(AuthResult {
				auth: ModelAuth {
					api_key: Some(key.clone()),
					..ModelAuth::default()
				},
				env: credential.and_then(|credential| credential.env.clone()),
				source: Some(String::from("stored credential")),
			}));
		}
		if nonempty(env_checked(ctx, "AWS_BEARER_TOKEN_BEDROCK", cancel).await?).is_some() {
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: None,
				source: Some(String::from("AWS_BEARER_TOKEN_BEDROCK")),
			}));
		}
		let stored_profile = credential
			.and_then(|credential| credential.env.as_ref())
			.and_then(|env| env.get("AWS_PROFILE"))
			.cloned()
			.filter(|profile| !profile.is_empty());
		let ambient_profile = match stored_profile {
			Some(_) => None,
			None => nonempty(env_checked(ctx, "AWS_PROFILE", cancel).await?),
		};
		if stored_profile.is_some() || ambient_profile.is_some() {
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: credential.and_then(|credential| credential.env.clone()),
				source: Some(if stored_profile.is_some() {
					String::from("stored credential")
				} else {
					String::from("AWS_PROFILE")
				}),
			}));
		}
		if nonempty(env_checked(ctx, "AWS_ACCESS_KEY_ID", cancel).await?).is_some()
			&& nonempty(env_checked(ctx, "AWS_SECRET_ACCESS_KEY", cancel).await?).is_some()
		{
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: None,
				source: Some(String::from("AWS access keys")),
			}));
		}
		if nonempty(env_checked(ctx, "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", cancel).await?).is_some() {
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: None,
				source: Some(String::from("ECS task role")),
			}));
		}
		if nonempty(env_checked(ctx, "AWS_CONTAINER_CREDENTIALS_FULL_URI", cancel).await?).is_some() {
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: None,
				source: Some(String::from("ECS task role")),
			}));
		}
		if nonempty(env_checked(ctx, "AWS_WEB_IDENTITY_TOKEN_FILE", cancel).await?).is_some() {
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: None,
				source: Some(String::from("web identity token")),
			}));
		}
		Ok(None)
	}
}

const VERTEX_ADC_PATH: &str = "~/.config/gcloud/application_default_credentials.json";

struct VertexApiKeyAuth;

#[async_trait]
impl ApiKeyAuth for VertexApiKeyAuth {
	fn name(&self) -> &str {
		"Google Cloud credentials"
	}

	fn has_login(&self) -> bool {
		true
	}

	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		let cancel = interaction.signal();
		aborted_if(&cancel)?;
		let method = interaction
			.prompt(AuthPrompt::Select {
				signal: None,
				message: String::from("Select Google Vertex AI authentication method:"),
				options: vec![
					AuthSelectOption {
						id: String::from("api-key"),
						label: String::from("Google Cloud API key"),
						description: None,
					},
					AuthSelectOption {
						id: String::from("adc"),
						label: String::from("Application Default Credentials"),
						description: None,
					},
					AuthSelectOption {
						id: String::from("service-account"),
						label: String::from("Service account credentials file"),
						description: None,
					},
				],
				default: None,
			})
			.await
			.map_err(AuthError::Message)?;
		aborted_if(&cancel)?;
		if method == "api-key" {
			let key = interaction
				.prompt(AuthPrompt::Secret {
					signal: None,
					message: String::from("Enter Google Cloud API key"),
					placeholder: None,
				})
				.await
				.map_err(AuthError::Message)?;
			return Ok(ApiKeyCredential {
				key: Some(key),
				env: None,
			});
		}
		if method != "adc" && method != "service-account" {
			return Err(AuthError::Message(format!(
				"Unknown Google Vertex AI auth method: {method}"
			)));
		}
		interaction.notify(AuthEvent::Info {
			message: if method == "adc" {
				String::from("Run `gcloud auth application-default login`, then provide the project and location.")
			} else {
				String::from("Provide a service account credentials file, project, and location.")
			},
			links: vec![AuthInfoLink {
				url: String::from("https://cloud.google.com/docs/authentication/provide-credentials-adc"),
				label: Some(String::from("Application Default Credentials")),
			}],
		});
		let project = interaction
			.prompt(AuthPrompt::Text {
				signal: None,
				message: String::from("Enter Google Cloud project ID"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		let location = interaction
			.prompt(AuthPrompt::Text {
				signal: None,
				message: String::from("Enter Google Cloud location"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		let credentials_path = if method == "service-account" {
			Some(
				interaction
					.prompt(AuthPrompt::Text {
						signal: None,
						message: String::from("Enter service account credentials file path"),
						placeholder: None,
					})
					.await
					.map_err(AuthError::Message)?,
			)
		} else {
			None
		};
		let mut env = ProviderEnv::new();
		env.insert(String::from("GOOGLE_CLOUD_PROJECT"), project);
		env.insert(String::from("GOOGLE_CLOUD_LOCATION"), location);
		if let Some(path) = credentials_path {
			env.insert(String::from("GOOGLE_APPLICATION_CREDENTIALS"), path);
		}
		Ok(ApiKeyCredential {
			key: None,
			env: Some(env),
		})
	}

	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		aborted_if(cancel)?;
		let credential_key = credential
			.and_then(|credential| credential.key.as_ref())
			.cloned()
			.filter(|key| !key.is_empty());
		let key = match credential_key {
			Some(key) => Some(key),
			None => nonempty(env_checked(ctx, "GOOGLE_CLOUD_API_KEY", cancel).await?),
		};
		if let Some(key) = key {
			return Ok(Some(AuthResult {
				auth: ModelAuth {
					api_key: Some(key),
					..ModelAuth::default()
				},
				env: None,
				source: Some(
					if credential
						.and_then(|credential| credential.key.as_ref())
						.is_some_and(|key| !key.is_empty())
					{
						String::from("stored credential")
					} else {
						String::from("GOOGLE_CLOUD_API_KEY")
					},
				),
			}));
		}
		let credential_env = credential.and_then(|credential| credential.env.as_ref());
		let adc_path = credential_env
			.and_then(|env| env.get("GOOGLE_APPLICATION_CREDENTIALS"))
			.cloned();
		let adc_path = match adc_path {
			Some(path) => Some(path),
			None => env_checked(ctx, "GOOGLE_APPLICATION_CREDENTIALS", cancel).await?,
		};
		aborted_if(cancel)?;
		let has_credentials = ctx.file_exists(adc_path.as_deref().unwrap_or(VERTEX_ADC_PATH)).await;
		aborted_if(cancel)?;
		let project = credential_env
			.and_then(|env| env.get("GOOGLE_CLOUD_PROJECT"))
			.cloned()
			.or(env_checked(ctx, "GOOGLE_CLOUD_PROJECT", cancel).await?)
			.or(env_checked(ctx, "GCLOUD_PROJECT", cancel).await?);
		let location = credential_env
			.and_then(|env| env.get("GOOGLE_CLOUD_LOCATION"))
			.cloned()
			.or(env_checked(ctx, "GOOGLE_CLOUD_LOCATION", cancel).await?);
		if has_credentials
			&& project.is_some_and(|value| !value.is_empty())
			&& location.is_some_and(|value| !value.is_empty())
		{
			return Ok(Some(AuthResult {
				auth: ModelAuth::default(),
				env: credential.and_then(|credential| credential.env.clone()),
				source: Some(if credential.is_some() {
					String::from("stored credential")
				} else {
					String::from("gcloud application default credentials")
				}),
			}));
		}
		Ok(None)
	}
}

struct CloudflareApiKeyAuth {
	kind: CloudflareAuthKind,
}

pub(crate) fn cloudflare_auth(kind: CloudflareAuthKind) -> Arc<dyn ApiKeyAuth> {
	Arc::new(CloudflareApiKeyAuth { kind })
}

async fn cloudflare_value(
	ctx: &dyn AuthContext,
	credential: Option<&ApiKeyCredential>,
	name: &str,
	cancel: &CancellationToken,
) -> Result<Option<String>, AuthError> {
	let from_credential = if name == CLOUDFLARE_API_KEY {
		credential.and_then(|credential| credential.key.clone())
	} else {
		credential
			.and_then(|credential| credential.env.as_ref())
			.and_then(|env| env.get(name))
			.cloned()
	};
	if from_credential.is_some() {
		return Ok(from_credential);
	}
	aborted_if(cancel)?;
	let value = ctx.env(name).await;
	aborted_if(cancel)?;
	Ok(value)
}

#[async_trait]
impl ApiKeyAuth for CloudflareApiKeyAuth {
	fn name(&self) -> &str {
		"Cloudflare API key"
	}

	fn has_login(&self) -> bool {
		true
	}

	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		let key = interaction
			.prompt(AuthPrompt::Secret {
				signal: None,
				message: String::from("Enter Cloudflare API key"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		let account_id = interaction
			.prompt(AuthPrompt::Text {
				signal: None,
				message: String::from("Enter Cloudflare account ID"),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		let mut env = ProviderEnv::new();
		env.insert(String::from(CLOUDFLARE_ACCOUNT_ID), account_id);
		if self.kind == CloudflareAuthKind::AiGateway {
			let gateway_id = interaction
				.prompt(AuthPrompt::Text {
					signal: None,
					message: String::from("Enter Cloudflare AI Gateway ID"),
					placeholder: None,
				})
				.await
				.map_err(AuthError::Message)?;
			env.insert(String::from(CLOUDFLARE_GATEWAY_ID), gateway_id);
		}
		Ok(ApiKeyCredential {
			key: Some(key),
			env: Some(env),
		})
	}

	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		let api_key = cloudflare_value(ctx, credential, CLOUDFLARE_API_KEY, cancel).await?;
		let account_id = cloudflare_value(ctx, credential, CLOUDFLARE_ACCOUNT_ID, cancel).await?;
		let gateway_id = if self.kind == CloudflareAuthKind::AiGateway {
			cloudflare_value(ctx, credential, CLOUDFLARE_GATEWAY_ID, cancel).await?
		} else {
			None
		};
		let (Some(api_key), Some(account_id)) =
			(api_key.filter(|v| !v.is_empty()), account_id.filter(|v| !v.is_empty()))
		else {
			return Ok(None);
		};
		if self.kind == CloudflareAuthKind::AiGateway && gateway_id.as_deref().filter(|v| !v.is_empty()).is_none() {
			return Ok(None);
		}
		let mut env = ProviderEnv::new();
		env.insert(String::from(CLOUDFLARE_ACCOUNT_ID), account_id);
		if let Some(gateway_id) = gateway_id.filter(|v| !v.is_empty()) {
			env.insert(String::from(CLOUDFLARE_GATEWAY_ID), gateway_id);
		}
		let source = if credential.is_some() {
			String::from("stored credential")
		} else {
			String::from(CLOUDFLARE_API_KEY)
		};
		let auth = if self.kind == CloudflareAuthKind::AiGateway {
			let mut headers = BTreeMap::new();
			headers.insert(String::from("cf-aig-authorization"), Some(format!("Bearer {api_key}")));
			headers.insert(String::from("Authorization"), None);
			headers.insert(String::from("x-api-key"), None);
			ModelAuth {
				headers: Some(headers),
				..ModelAuth::default()
			}
		} else {
			ModelAuth {
				api_key: Some(api_key),
				..ModelAuth::default()
			}
		};
		Ok(Some(AuthResult {
			auth,
			env: Some(env),
			source: Some(source),
		}))
	}
}

fn api_key_name(provider_id: &str) -> Option<&'static str> {
	match provider_id {
		"ant-ling" => Some("Ant Ling API key"),
		"azure" => Some("Azure OpenAI API key"),
		"baseten" => Some("Baseten API key"),
		"cerebras" => Some("Cerebras API key"),
		"deepseek" => Some("DeepSeek API key"),
		"fireworks" => Some("Fireworks API key"),
		"github-copilot" => Some("GitHub Copilot token"),
		"google" => Some("Gemini API key"),
		"groq" => Some("Groq API key"),
		"huggingface" => Some("Hugging Face token"),
		"kimi-coding" => Some("Kimi API key"),
		"meta" => Some("Meta Model API key"),
		"minimax-cn" => Some("MiniMax CN API key"),
		"minimax" => Some("MiniMax API key"),
		"mistral" => Some("Mistral API key"),
		"moonshotai-cn" | "moonshotai" => Some("Moonshot AI API key"),
		"nvidia" => Some("NVIDIA API key"),
		"openai" => Some("OpenAI API key"),
		"opencode" | "opencode-go" => Some("OpenCode API key"),
		"openrouter" => Some("OpenRouter API key"),
		"qwen-token-plan" => Some("Qwen Token Plan Team API key"),
		"qwen-token-plan-cn" => Some("Qwen Token Plan Team CN API key"),
		"qwen-token-plan-individual" => Some("Qwen Token Plan Individual API key"),
		"qwen-token-plan-individual-cn" => Some("Qwen Token Plan Individual CN API key"),
		"radius" => Some("Radius API key"),
		"together" => Some("Together API key"),
		"typesafe" => Some("TypeSafe API key"),
		"vercel-ai-gateway" => Some("Vercel AI Gateway API key"),
		"xai" => Some("xAI API key"),
		"xiaomi-token-plan-ams" => Some("Xiaomi Token Plan AMS API key"),
		"xiaomi-token-plan-cn" => Some("Xiaomi Token Plan CN API key"),
		"xiaomi-token-plan-sgp" => Some("Xiaomi Token Plan SGP API key"),
		"xiaomi" => Some("Xiaomi API key"),
		"zai-coding-cn" => Some("Z.AI Coding CN API key"),
		"zai" => Some("Z.AI API key"),
		_ => None,
	}
}

/// Build provider auth descriptors for a provider id.
pub fn auth_for(provider_id: &str) -> ProviderAuth {
	let api_key: Option<Arc<dyn ApiKeyAuth>> = match provider_id {
		"anthropic" => Some(Arc::new(AnthropicApiKeyAuth)),
		"amazon-bedrock" => Some(Arc::new(BedrockApiKeyAuth)),
		"google-vertex" => Some(Arc::new(VertexApiKeyAuth)),
		"cloudflare-workers-ai" => Some(Arc::new(CloudflareApiKeyAuth {
			kind: CloudflareAuthKind::WorkersAi,
		})),
		"cloudflare-ai-gateway" => Some(Arc::new(CloudflareApiKeyAuth {
			kind: CloudflareAuthKind::AiGateway,
		})),
		_ => {
			let name = api_key_name(provider_id);
			let env_vars = get_api_key_env_vars(provider_id);
			match (name, env_vars) {
				(Some(name), Some(env_vars)) => {
					let env_vars: Vec<&str> = env_vars;
					Some(env_api_key_auth(name, &env_vars))
				}
				_ => None,
			}
		}
	};
	let oauth = OAuthFlowAuth::from_provider(provider_id).map(|auth| Arc::new(auth) as Arc<dyn OAuthAuth>);
	if api_key.is_none() && oauth.is_none() {
		// Providers without a declared auth method still expose ambient availability.
		return ProviderAuth {
			api_key: Some(ambient_api_key_auth("Ambient")),
			oauth: None,
		};
	}
	ProviderAuth { api_key, oauth }
}

fn get_base_url_from_token(token: &str) -> Option<String> {
	let start = token.find("proxy-ep=")? + "proxy-ep=".len();
	let rest = &token[start..];
	let host = rest.split(';').next()?;
	if host.is_empty() {
		return None;
	}
	Some(format!("https://{}", host.replacen("proxy.", "api.", 1)))
}

/// Base URL for a GitHub Copilot token (its `proxy-ep` claim) or an enterprise deployment.
pub fn github_copilot_base_url(token: Option<&str>, enterprise_domain: Option<&str>) -> String {
	if let Some(url) = token.and_then(get_base_url_from_token) {
		return url;
	}
	match enterprise_domain {
		Some(domain) => format!("https://copilot-api.{domain}"),
		None => String::from("https://api.individual.githubcopilot.com"),
	}
}

fn normalize_copilot_domain(value: &str) -> Option<String> {
	let trimmed = value.trim();
	if trimmed.is_empty() {
		return None;
	}
	if let Ok(url) = reqwest::Url::parse(trimmed) {
		return url.host_str().map(str::to_string);
	}
	reqwest::Url::parse(&format!("https://{trimmed}"))
		.ok()
		.and_then(|url| url.host_str().map(str::to_string))
}

/// Resolve request auth from a stored OAuth credential (synchronous compatibility helper).
pub fn model_auth_for_oauth(provider_id: &str, credential: &OAuthCredential) -> ModelAuth {
	match provider_id {
		"github-copilot" => {
			let enterprise = credential
				.extra
				.get("enterpriseUrl")
				.and_then(serde_json::Value::as_str)
				.and_then(normalize_copilot_domain);
			ModelAuth {
				api_key: Some(credential.access.clone()),
				headers: None,
				base_url: Some(github_copilot_base_url(Some(&credential.access), enterprise.as_deref())),
			}
		}
		"kimi-coding" | "google-ai-ultra" => {
			let mut headers = BTreeMap::new();
			headers.insert(
				String::from("Authorization"),
				Some(format!("Bearer {}", credential.access)),
			);
			ModelAuth {
				api_key: None,
				headers: Some(headers),
				base_url: None,
			}
		}
		_ => ModelAuth {
			api_key: Some(credential.access.clone()),
			headers: None,
			base_url: None,
		},
	}
}
