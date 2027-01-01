use crate::workspace::Catalog;
use std::io::{self, IsTerminal, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Management {
    List,
    Create(String, Option<String>),
    Rename(String, String),
    Delete(String),
}

impl Management {
    pub(super) fn parse(flag: &str, args: &[String]) -> Result<Self, String> {
        match (flag, args) {
            ("--list-workspaces", []) => Ok(Self::List),
            ("--create-workspace", [name]) => Ok(Self::Create(name.clone(), None)),
            ("--create-workspace", [name, option, source]) if option == "--clone" => {
                Ok(Self::Create(name.clone(), Some(source.clone())))
            }
            ("--rename-workspace", [name, to]) => Ok(Self::Rename(name.clone(), to.clone())),
            ("--delete-workspace", [name]) => Ok(Self::Delete(name.clone())),
            _ => Err(format!("Invalid arguments for {flag}. See theseus --help.")),
        }
    }

    pub(super) fn run(self, catalog: &Catalog) -> io::Result<()> {
        match self {
            Self::List => {
                let active = catalog.active()?;
                for name in catalog.list()? {
                    let marker = if name == active { "*" } else { " " };
                    println!("{marker} {name}");
                }
            }
            Self::Create(name, source) => {
                if source.is_some() {
                    eprintln!("Cloning the complete configuration, including credentials.");
                }
                catalog.create(&name, source.as_deref())?;
                println!("Created workspace {name}");
            }
            Self::Rename(name, to) => {
                catalog.rename(&name, &to)?;
                println!("Renamed workspace {name} to {to}");
            }
            Self::Delete(name) => {
                let target = catalog.prepare_removal(&name)?;
                if !io::stdin().is_terminal() {
                    return Err(io::Error::other(
                        "Deletion requires confirmation in a terminal",
                    ));
                }
                eprint!(
                    "Delete {} including config, credentials, history and logs? Type {name} to confirm: ",
                    target.path.display()
                );
                io::stderr().flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if answer.trim() != name {
                    return Err(io::Error::other("Deletion cancelled"));
                }
                catalog.remove(target)?;
                println!("Deleted workspace {name}");
            }
        }
        Ok(())
    }
}
