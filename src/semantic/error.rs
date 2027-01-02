use std::error::Error;
use std::fmt;

use serde_json::Value;

/// 语义模型与表达式校验的稳定错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSpecErrorCode {
    /// 模型 YAML 反序列化、未知字段、大小或 YAML 语法限制错误。
    ModelParse,
    /// 模型静态引用、用途、参数或表达式静态类型配置错误。
    InvalidModelConfig,
    /// 表达式词法或语法结构错误。
    ExpressionSyntax,
    /// 表达式包含禁用 SQL 构造或超出首版白名单的能力。
    UnsupportedExpression,
}

impl ModelSpecErrorCode {
    /// 返回稳定的对外大写错误码字符串。
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ModelParse => "MODEL_PARSE_ERROR",
            Self::InvalidModelConfig => "INVALID_MODEL_CONFIG",
            Self::ExpressionSyntax => "EXPRESSION_SYNTAX_ERROR",
            Self::UnsupportedExpression => "UNSUPPORTED_EXPRESSION",
        }
    }
}

/// 语义模型与表达式解析领域的结构化错误（保留底层 YAML 错误链）。
#[derive(Debug)]
pub struct ModelSpecError {
    code: ModelSpecErrorCode,
    message: String,
    path: Option<String>,
    details: Value,
    yaml_source: Option<Box<serde_yaml::Error>>,
}

impl ModelSpecError {
    pub(crate) fn new(
        code: ModelSpecErrorCode,
        message: impl Into<String>,
        path: Option<String>,
        details: Value,
        yaml_source: Option<serde_yaml::Error>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            path,
            details,
            yaml_source: yaml_source.map(Box::new),
        }
    }

    pub(crate) fn invalid_config(
        message: impl Into<String>,
        path: Option<String>,
        details: Value,
    ) -> Self {
        Self::new(
            ModelSpecErrorCode::InvalidModelConfig,
            message,
            path,
            details,
            None,
        )
    }

    pub(crate) fn syntax(message: impl Into<String>, details: Value) -> Self {
        Self::new(
            ModelSpecErrorCode::ExpressionSyntax,
            message,
            Some("expression".to_string()),
            details,
            None,
        )
    }

    pub(crate) fn unsupported(
        message: impl Into<String>,
        construct: &str,
        mut details: Value,
    ) -> Self {
        if let Some(obj) = details.as_object_mut() {
            obj.insert(
                "construct".to_string(),
                Value::String(construct.to_string()),
            );
        }
        Self::new(
            ModelSpecErrorCode::UnsupportedExpression,
            message,
            Some("expression".to_string()),
            details,
            None,
        )
    }

    pub(crate) fn with_model_path(mut self, new_path: String) -> Self {
        if self.yaml_source.is_none() {
            self.path = Some(new_path);
        }
        self
    }

    /// 返回稳定错误码枚举。
    pub fn code(&self) -> ModelSpecErrorCode {
        self.code
    }

    /// 返回人类可读的错误说明。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 返回模型内属性路径（如有）。
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// 返回结构化错误上下文。
    pub fn details(&self) -> &Value {
        &self.details
    }
}

impl fmt::Display for ModelSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(p) => write!(f, "[{}] {}: {}", self.code.as_str(), p, self.message),
            None => write!(f, "[{}] {}", self.code.as_str(), self.message),
        }
    }
}

impl Error for ModelSpecError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.yaml_source
            .as_deref()
            .map(|e| e as &(dyn Error + 'static))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_codes_and_source_chain_are_stable() {
        assert_eq!(ModelSpecErrorCode::ModelParse.as_str(), "MODEL_PARSE_ERROR");
        assert_eq!(
            ModelSpecErrorCode::InvalidModelConfig.as_str(),
            "INVALID_MODEL_CONFIG"
        );
        assert_eq!(
            ModelSpecErrorCode::ExpressionSyntax.as_str(),
            "EXPRESSION_SYNTAX_ERROR"
        );
        assert_eq!(
            ModelSpecErrorCode::UnsupportedExpression.as_str(),
            "UNSUPPORTED_EXPRESSION"
        );

        let yaml_err = serde_yaml::from_str::<serde_json::Value>("a: [unclosed").unwrap_err();
        let err = ModelSpecError::new(
            ModelSpecErrorCode::ModelParse,
            "bad yaml",
            None,
            json!({}),
            Some(yaml_err),
        );
        assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");
        assert!(err.to_string().starts_with("[MODEL_PARSE_ERROR]"));
        assert!(err.source().is_some());

        let expr_err = ModelSpecError::unsupported("bad", "OVER", json!({"a": 1}))
            .with_model_path("datasets[0]".to_string());
        assert_eq!(expr_err.code().as_str(), "UNSUPPORTED_EXPRESSION");
        assert_eq!(expr_err.path(), Some("datasets[0]"));
        assert_eq!(expr_err.details()["a"], json!(1));
        assert!(expr_err.source().is_none());
    }
}
