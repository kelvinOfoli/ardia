import { createContext, useContext } from "react";

export const PageParked = createContext(false);

export const usePageParked = () => useContext(PageParked);
