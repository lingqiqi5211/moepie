//! Shared OpenAPI rules for the management listener. Register the Rust types
//! alongside each operation, including nested types and distinct page schemas.
use serde_json::json;
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{
        Content, HttpMethod, ObjectBuilder, OpenApi, Ref, Required, Response, ResponseBuilder,
        SecurityRequirement, Type,
        path::{OperationBuilder, ParameterBuilder, ParameterIn},
        request_body::RequestBodyBuilder,
        security::{ApiKey, ApiKeyValue, SecurityScheme},
    },
};

use super::types::{ApiProblem, Page};

const JSON: &str = "application/json";
const SESSION: &str = "webSession";
const ERRORS: [(&str, &str, &str); 8] = [
    ("400", "InvalidInput", "Invalid input"),
    ("401", "Unauthorized", "Session required"),
    ("403", "Forbidden", "Access denied"),
    ("404", "NotFound", "Unknown resource"),
    ("409", "Conflict", "Conflict or stale revision"),
    ("429", "RateLimited", "Rate limited"),
    ("500", "Internal", "Internal error"),
    ("503", "Unavailable", "Temporarily unavailable"),
];

pub(super) struct Registry<'a> {
    doc: &'a mut OpenApi,
    scope: &'static str,
}

impl<'a> Registry<'a> {
    pub fn gateway(doc: &'a mut OpenApi) -> Self {
        let components = doc.components.get_or_insert_default();
        let mut cookie = ApiKeyValue::new("magpie_web_3430");
        cookie.description = Some(
            "HttpOnly session from the web sign-in link. Replace 3430 with the actual management port."
                .into(),
        );
        components.add_security_scheme(SESSION, SecurityScheme::ApiKey(ApiKey::Cookie(cookie)));
        for (_, name, reason) in ERRORS {
            let response = ResponseBuilder::new().description(reason).content(
                JSON,
                Content::new(Some(Ref::from_schema_name(ApiProblem::name()))),
            );
            components.responses.insert(name.into(), response.into());
        }
        let mut registry = Self {
            doc,
            scope: "gateway",
        };
        registry.register::<ApiProblem>();
        registry
    }

    pub fn local(doc: &'a mut OpenApi) -> Self {
        Self {
            doc,
            scope: "local",
        }
    }

    fn register<T: ToSchema>(&mut self) -> Ref {
        let schemas = &mut self.doc.components.get_or_insert_default().schemas;
        let mut nested = Vec::new();
        T::schemas(&mut nested);
        schemas.extend(nested);
        schemas.insert(T::name().into_owned(), T::schema());
        Ref::from_schema_name(T::name())
    }

    fn operation(&self, id: &str, path: &str) -> OperationBuilder {
        let mut op = OperationBuilder::new()
            .operation_id(Some(id))
            .tag(self.scope)
            .security(SecurityRequirement::new(SESSION, Vec::<String>::new()));
        for name in path
            .split('/')
            .filter_map(|p| p.strip_prefix('{')?.strip_suffix('}'))
        {
            op = op.parameter(
                ParameterBuilder::new()
                    .name(name)
                    .parameter_in(ParameterIn::Path)
                    .required(Required::True)
                    .schema(Some(String::schema())),
            );
        }
        for (code, name, _) in ERRORS {
            op = op.response(code, Ref::from_response_name(name));
        }
        op
    }

    fn add(&mut self, method: HttpMethod, path: &str, op: OperationBuilder) {
        let mut op = op.build();
        let metadata = op.extensions.get_or_insert_default();
        metadata.insert("x-moepie-listener".into(), json!("management"));
        metadata.insert("x-moepie-scope".into(), json!(self.scope));
        metadata.insert("x-moepie-implemented".into(), json!(false));
        let path = format!("/api/v2/{}{path}", self.scope);
        self.doc.paths.add_path_operation(path, vec![method], op);
    }

    pub fn get<T: ToSchema>(&mut self, id: &str, path: &str) {
        let response = json_response(self.register::<T>());
        let op = self.operation(id, path).response("200", response);
        self.add(HttpMethod::Get, path, op);
    }

    pub fn list<T: ToSchema>(&mut self, id: &str, path: &str) {
        self.register::<T>();
        // ToSchema::name() alone returns "Page" for every instantiation.
        let page = format!("Page_{}", T::name());
        self.doc
            .components
            .get_or_insert_default()
            .schemas
            .insert(page.clone(), Page::<T>::schema());
        let op = self
            .operation(id, path)
            .parameter(
                ParameterBuilder::new()
                    .name("cursor")
                    .parameter_in(ParameterIn::Query)
                    .description(Some(
                        "Opaque nextCursor from the preceding page of this collection",
                    ))
                    .schema(Some(String::schema())),
            )
            .parameter(
                ParameterBuilder::new()
                    .name("limit")
                    .parameter_in(ParameterIn::Query)
                    .description(Some("Maximum rows per page"))
                    .schema(Some(
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .minimum(Some(1))
                            .maximum(Some(200))
                            .default(Some(json!(50))),
                    )),
            )
            .response("200", json_response(Ref::from_schema_name(page)));
        self.add(HttpMethod::Get, path, op);
    }

    pub fn write<I: ToSchema, O: ToSchema>(&mut self, method: HttpMethod, id: &str, path: &str) {
        let request = RequestBodyBuilder::new()
            .required(Some(Required::True))
            .content(JSON, Content::new(Some(self.register::<I>())))
            .build();
        let response = json_response(self.register::<O>());
        let op = self
            .operation(id, path)
            .request_body(Some(request))
            .response("200", response);
        self.add(method, path, op);
    }

    pub fn action<T: ToSchema>(&mut self, id: &str, path: &str) {
        let response = json_response(self.register::<T>());
        let op = self.operation(id, path).response("200", response);
        self.add(HttpMethod::Post, path, op);
    }

    pub fn delete(&mut self, id: &str, path: &str) {
        let op = self
            .operation(id, path)
            .response("204", Response::new("Deleted"));
        self.add(HttpMethod::Delete, path, op);
    }

    pub fn stream<T: ToSchema>(&mut self, id: &str) {
        let path = "/events";
        let response = ResponseBuilder::new()
            .description("Schema describes the JSON data of one SSE event")
            .content(
                "text/event-stream",
                Content::new(Some(self.register::<T>())),
            );
        let op = self
            .operation(id, path)
            .parameter(
                ParameterBuilder::new()
                    .name("Last-Event-ID")
                    .parameter_in(ParameterIn::Header)
                    .description(Some("Last event seen on this origin and stream"))
                    .schema(Some(String::schema())),
            )
            .response("200", response);
        self.add(HttpMethod::Get, path, op);
    }
}

fn json_response(schema: Ref) -> Response {
    ResponseBuilder::new()
        .description("Success")
        .content(JSON, Content::new(Some(schema)))
        .build()
}
